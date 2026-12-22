"""使用项目建表语句和临时原图验证只读检查。"""

from contextlib import closing
import hashlib
import io
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from PIL import Image
import library_health as health


class HealthTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name) / '旧库 #1'
        self.root.mkdir()
        self.db = self.root / 'archive.db'
        for folder in ('thumbnails', 'raw', 'metadata'):
            (self.root / folder).mkdir()
        schema = Path(__file__).resolve().parents[1] / 'src-tauri/src/db/schema.rs'
        sql = schema.read_text(encoding='utf-8').split('r#"', 1)[1].split('"#;', 1)[0]
        self.image = self.root / '图.png'
        Image.new('RGB', (6, 8)).save(self.image)
        (self.root / 'bad.jpg').write_bytes(b'broken')
        (self.root / 'empty.png').touch()
        (self.root / 'thumbnails/local-8.jpg').write_bytes(self.image.read_bytes())
        (self.root / 'raw/999.json').write_text('{}')
        with closing(sqlite3.connect(self.db)) as conn:
            conn.executescript(sql)
            conn.executemany('INSERT INTO artworks(id,pixiv_id,page_count,last_synced) VALUES(?,?,?,?)', [
                (1, 101, 3, '2026-12-12'), (2, 102, 2, '2026-12-12'),
                (3, 103, 1, None), (4, -8, 1, None)])
            conn.executemany('INSERT INTO images(artwork_id,page,path,sha256) VALUES(?,?,?,?)', [
                (1, 0, '图.png', 'f' * 64), (1, 2, 'bad.jpg', None),
                (2, 0, 'offline/2.png', None), (2, 1, 'missing.jpg', None),
                (3, 0, str(self.image), None), (3, 0, 'empty.png', None),
                (4, 0, '图.png', hashlib.sha256(self.image.read_bytes()).hexdigest().upper())])
            conn.commit()

    def run_scan(self, root=None):
        output = io.StringIO()
        with closing(health.snapshot(self.db)) as conn:
            with self.assertRaises(sqlite3.OperationalError):
                conn.execute('DELETE FROM artworks')
            status = health.scan(conn, root or self.root, output)
        return status, [json.loads(line) for line in output.getvalue().splitlines()]

    def hashes(self):
        return {p: hashlib.sha256(p.read_bytes()).digest() for p in self.root.rglob('*') if p.is_file()}

    def test_findings_and_read_only(self):
        before = self.hashes()
        status, rows = self.run_scan()
        self.assertEqual(status, 0)
        self.assertEqual(before, self.hashes())
        self.assertEqual(rows[-1]['checked'], 4)
        self.assertEqual(rows[-1]['counts']['orphan_candidate'], 1)
        issues = {r['pixiv_id']: {i['code']: i for i in r['issues']} for r in rows if 'issues' in r}
        self.assertEqual(issues[101]['page_gaps']['ranges'], [[1, 1]])
        self.assertTrue({'hash_mismatch', 'decode_failed', 'shared_path', 'missing_thumbnail', 'metadata'} <= issues[101].keys())
        self.assertEqual(set(issues[102]), {'directory_unavailable', 'missing_file', 'metadata', 'missing_thumbnail'})
        self.assertTrue({'duplicate_pages', 'unknown_total', 'empty_file', 'shared_path'} <= issues[103].keys())
        self.assertEqual(set(issues[-8]), {'shared_path'})
        self.assertEqual(issues[-8]['shared_path']['other_id'], 101)

    def test_clean_work_and_missing_asset_directory(self):
        with closing(sqlite3.connect(self.db)) as conn:
            conn.execute('DELETE FROM images WHERE artwork_id <> 4')
            conn.execute('DELETE FROM artworks WHERE id <> 4')
            conn.commit()
        (self.root / 'thumbnails').rename(self.root / 'offline-thumbs')
        status, rows = self.run_scan()
        self.assertEqual(status, 0)
        self.assertEqual(rows[-1]['affected'], 0)
        self.assertEqual(rows[-1]['counts']['assets_unavailable'], 1)
        self.assertNotIn('missing_thumbnail', rows[-1]['counts'])

    def test_cancel_keeps_completed_work(self):
        original = health.examine

        def interrupt(conn, root, work, *args):
            if work['id'] == 2:
                raise KeyboardInterrupt
            return original(conn, root, work, *args)

        with patch.object(health, 'examine', interrupt):
            status, rows = self.run_scan()
        self.assertEqual(status, 130)
        self.assertEqual(rows[-1]['status'], 'cancelled')
        self.assertEqual(rows[-1]['checked'], 1)
        self.assertEqual(rows[-2]['pixiv_id'], 101)

    def test_cli_preserves_existing_files_and_rejects_wal(self):
        report = self.root / 'report.jsonl'
        cmd = [sys.executable, health.__file__, str(self.db), str(report)]
        subprocess.run(cmd, check=True)
        before = self.hashes()
        self.assertEqual(subprocess.run(cmd, stderr=subprocess.DEVNULL).returncode, 1)
        self.assertEqual(before, self.hashes())
        Path(str(self.db) + '-wal').write_bytes(b'wal')
        with self.assertRaises(ValueError):
            health.snapshot(self.db)

    def test_large_gap_and_unknown_tail(self):
        self.assertEqual(list(health.gaps([2, 4], None)), [[0, 1], [3, 3]])
        self.assertEqual(list(health.gaps([0], 10**12)), [[1, 10**12 - 1]])


if __name__ == '__main__':
    unittest.main()
