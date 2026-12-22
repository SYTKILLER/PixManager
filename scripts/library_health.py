"""检查已关闭的 PixOwO 数据库副本。需要 Python 3.11+ 和 Pillow。"""

import argparse
from collections import Counter
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import re
import sqlite3
import stat
import sys

from PIL import Image


def snapshot(database):
    database = database.resolve(strict=True)
    for suffix in ('-wal', '-journal'):
        sidecar = Path(str(database) + suffix)
        if sidecar.exists() and sidecar.stat().st_size:
            raise ValueError('副本带有事务日志，请先关闭应用并重新导出完整数据库快照')
    conn = sqlite3.connect(database.as_uri() + '?mode=ro&immutable=1', uri=True)
    conn.row_factory = sqlite3.Row
    conn.execute('PRAGMA query_only = ON')
    conn.execute('PRAGMA trusted_schema = OFF')
    return conn


def gaps(pages, total):
    # 区间两端都从 0 开始。超大的旧库页数只会增加区间终点。
    start = 0
    for page in sorted(pages):
        if page > start:
            yield [start, page - 1]
        start = page + 1
    if total and start < total:
        yield [start, total - 1]


def check_file(path, expected, add):
    try:
        info = path.stat()
        if not stat.S_ISREG(info.st_mode):
            add('invalid_path', '请核对原图文件路径')
            return
        if info.st_size == 0:
            add('empty_file', '文件为空，请从备份恢复或重新下载')
            return
        if expected:
            with path.open('rb') as stream:
                actual = hashlib.file_digest(stream, 'sha256').hexdigest()
            if actual != str(expected).lower():
                add('hash_mismatch', '请与备份核对内容和文件归属', expected=expected, actual=actual)
        with path.open('rb') as stream:
            try:
                if path.suffix.lower() == '.webm':
                    if not stream.read(4096).startswith(bytes.fromhex('1a45dfa3')):
                        add('decode_failed', 'WebM 文件头无效，请核对原文件')
                    return
                with Image.open(stream, formats=['PNG', 'JPEG', 'GIF', 'WEBP']) as image:
                    image.load()
            except Image.DecompressionBombError:
                add('decode_limit', '图片超过解码安全上限，请单独检查')
            except (OSError, ValueError, SyntaxError, EOFError) as error:
                if isinstance(error, OSError) and error.errno:
                    raise
                add('decode_failed', '请核对图片格式或从备份恢复', detail=str(error))
    except FileNotFoundError:
        if path.parent.is_dir():
            add('missing_file', '请核对文件名或从备份恢复')
        else:
            add('directory_unavailable', '请连接存储设备并确认目录后复查')
    except (OSError, ValueError) as error:
        add('unreadable', '请核对路径和访问权限', detail=str(error))


def source_path(root, value):
    return Path(os.path.abspath(root / value))


def examine(conn, root, work, owners, shared, covers):
    pid = work['pixiv_id']
    issues = []

    def issue(code, advice, **details):
        issues.append(dict(code=code, advice=advice, **details))

    total = work['page_count']
    if not isinstance(total, int) or total <= 0 or (pid > 0 and not work['last_synced']):
        issue('unknown_total', '总页数待核实，请核对作品详情', recorded=total)
        total = None
    pages = Counter()
    for row in conn.execute('SELECT page, path, sha256 FROM images WHERE artwork_id=? ORDER BY page', (work['id'],)):
        page = row['page']
        if not isinstance(page, int) or page < 0:
            issue('invalid_page', '请核对页码', page=page)
        else:
            pages[page] += 1
            if total and page >= total:
                issue('unexpected_page', '请核对页码与总页数', page=page, total=total)
        raw = row['path']
        if not isinstance(raw, str) or not raw.strip() or '\x00' in raw:
            issue('invalid_path', '请核对原图文件路径', page=page)
            continue
        path = source_path(root, raw)
        if path in shared:
            other = owners[path] if owners[path] != pid else shared[path]
            issue('shared_path', '请核对关联作品，保留原图', page=page, path=str(path), other_id=other)
        check_file(path, row['sha256'], lambda *args, **kw: issue(*args, page=page, path=str(path), **kw))
    if not pages:
        issue('no_images', '请核对原图目录并重新扫描')
    missing = list(gaps(pages, total))
    if missing:
        issue('page_gaps', '请核对缺页并补扫或补下载', ranges=missing)
    duplicate = [p for p, count in pages.items() if count > 1]
    if duplicate:
        issue('duplicate_pages', '请核对同页的多条记录', pages=duplicate)
    if covers is not None and pid not in covers:
        issue('missing_thumbnail', '可用本地原图重建缩略图')
    if pid > 0:
        missing_fields = [key for key in ('title', 'author_name', 'tags') if not str(work[key] or '').strip()]
        if missing_fields:
            issue('metadata', '可联网同步并核对作品详情', fields=missing_fields)
    return issues


def assets(root, ids, emit):
    covers = None
    for folder, pattern in [('thumbnails', r'(local-\d+|-?\d+)\.jpg'), ('raw', r'(-?\d+)\.json'), ('metadata', r'(-?\d+)\.json')]:
        directory = root / folder
        try:
            found = set()
            for entry in directory.iterdir():
                match = re.fullmatch(pattern, entry.name, re.IGNORECASE)
                if not match or not entry.is_file():
                    continue
                pid = int(match[1].lower().replace('local-', '-'))
                found.add(pid)
                if pid not in ids:
                    emit(dict(code='orphan_candidate', path=str(entry), advice='副本中无对应作品，请核对来源并保留原文件'))
            if folder == 'thumbnails':
                covers = found
        except OSError as error:
            emit(dict(code='assets_unavailable', path=str(directory), detail=str(error), advice='该目录未检查，可补齐副本后重试'))
    return covers


def scan(conn, root, report):
    counts = Counter()
    checked = affected = 0
    status = 'complete'

    def emit(record):
        report.write(json.dumps(record, ensure_ascii=False) + '\n')
        report.flush()

    def asset_issue(record):
        counts[record['code']] += 1
        emit(record)

    try:
        ids = {row[0] for row in conn.execute('SELECT pixiv_id FROM artworks')}
        emit(dict(total=len(ids), page_base=0, range_end_inclusive=True))
        covers = assets(root, ids, asset_issue)
        # 每条共享路径只保留两个不同的作品 ID，足以为每件作品指出另一位引用者。
        owners = {}
        shared = {}
        for raw, pid in conn.execute('SELECT i.path, a.pixiv_id FROM images i JOIN artworks a ON a.id=i.artwork_id'):
            if isinstance(raw, str) and raw.strip() and '\x00' not in raw:
                path = source_path(root, raw)
                if owners.setdefault(path, pid) != pid:
                    shared[path] = pid
        for work in conn.execute('''SELECT id, pixiv_id, page_count, last_synced, title, author_name,
                EXISTS(SELECT 1 FROM artwork_tags at JOIN tags t ON t.id=at.tag_id
                       WHERE at.artwork_id=a.id AND trim(t.name) <> '') AS tags
                FROM artworks a ORDER BY id'''):
            pid = work['pixiv_id']
            issues = examine(conn, root, work, owners, shared, covers)
            if issues:
                emit(dict(pixiv_id=pid, issues=issues))
                affected += 1
                counts.update(item['code'] for item in issues)
            checked += 1
    except KeyboardInterrupt:
        status = 'cancelled'
    emit(dict(status=status, checked=checked, affected=affected, counts=counts))
    return 130 if status == 'cancelled' else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('database', type=Path, help='静态数据库副本，原图按库中路径读取')
    parser.add_argument('report', type=Path, help='新建 UTF-8 JSONL 报告，已有文件会保留')
    args = parser.parse_args()
    try:
        with closing(snapshot(args.database)) as conn, args.report.open('x', encoding='utf-8') as output:
            return scan(conn, args.database.resolve().parent, output)
    except (OSError, sqlite3.Error, ValueError) as error:
        print(f'检查未完成，{error}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
