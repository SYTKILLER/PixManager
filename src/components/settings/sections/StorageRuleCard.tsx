import { useEffect, useState } from "react";

import { CMD, call, isAppError } from "../../../lib/ipc";
import { useUi } from "../../../stores/ui";
import type { ReorgImpactPreview, StorageRuleConfig } from "../../../types/ipc";
import { Button, Field, NumberField, SectionCard, Switch } from "../../ui";

/**
 * 存储与命名规则设置卡片。
 * 明确标注自动打包阈值为 `>= N`，保存后默认仅作用于今后的新下载，绝不静默重整理旧图库。
 */
export function StorageRuleCard() {
  const pushToast = useUi((state) => state.pushToast);
  const [config, setConfig] = useState<StorageRuleConfig | null>(null);
  const [thresholdText, setThresholdText] = useState("6");
  const [saving, setSaving] = useState(false);
  const [preview, setPreview] = useState<ReorgImpactPreview | null>(null);

  useEffect(() => {
    void call<StorageRuleConfig>(CMD.archiveGetRules)
      .then((cfg) => {
        setConfig(cfg);
        setThresholdText(String(cfg.auto_zip_threshold));
      })
      .catch(() => undefined);
  }, []);

  if (!config) return null;

  const save = async () => {
    const threshold = Math.max(2, Math.floor(Number(thresholdText) || 6));
    const next: StorageRuleConfig = { ...config, auto_zip_threshold: threshold };
    setSaving(true);
    try {
      const saved = await call<StorageRuleConfig>(CMD.archiveSaveRules, { config: next });
      setConfig(saved);
      setThresholdText(String(saved.auto_zip_threshold));
      setPreview(null);
      pushToast({
        title: "存储与命名规则已保存",
        detail: "默认仅应用于今后的新下载；如需检查对存量图库的影响，请点击「预演影响」。",
        tone: "info",
      });
    } catch (reason) {
      pushToast({
        title: "保存存储规则失败",
        detail: isAppError(reason) ? reason.message : String(reason),
        tone: "error",
      });
    } finally {
      setSaving(false);
    }
  };

  const runPreview = async () => {
    try {
      const result = await call<ReorgImpactPreview>(CMD.archivePreviewReorg);
      setPreview(result);
    } catch (reason) {
      pushToast({
        title: "预演统计失败",
        detail: isAppError(reason) ? reason.message : String(reason),
        tone: "error",
      });
    }
  };

  return (
    <SectionCard
      title="存储与命名规则"
      description="保存后默认仅应用于今后的新下载。所有自动打包与解包操作均先写入恢复区，不会静默删除原文件。"
    >
      <Field label="按作者建立一级子目录" description="默认关闭，平铺单图、多图作品独立建文件夹。">
        <Switch
          label="按作者建立一级子目录"
          checked={config.use_author_dir}
          onChange={(checked) => setConfig({ ...config, use_author_dir: checked })}
        />
      </Field>
      <Field
        label="自动打包为 ZIP"
        description="开启后，多图作品达到下方阈值时自动无损（Stored）封装为 ZIP 归档。"
      >
        <Switch
          label="自动打包为 ZIP"
          checked={config.auto_zip_enabled}
          onChange={(checked) => setConfig({ ...config, auto_zip_enabled: checked })}
        />
      </Field>
      <Field
        label="自动打包阈值（>= N）"
        description="当作品页数大于等于 N 张时自动打包为 ZIP（最低 2 张）。"
      >
        <div className="w-32">
          <NumberField
            value={thresholdText}
            onChange={setThresholdText}
            min={2}
            step={1}
            unit="张"
            ariaLabel="自动打包阈值"
          />
        </div>
      </Field>
      <Field label="单图命名模板" description="必须包含 {id}，可用变量：{title} / {id} / {author} / {author_id}">
        <input
          type="text"
          value={config.single_template}
          onChange={(e) => setConfig({ ...config, single_template: e.target.value })}
          className="w-60 rounded border border-line bg-surface-2 px-2.5 py-1 text-label text-text outline-none focus:border-accent"
        />
      </Field>
      <Field label="多图文件夹模板" description="必须包含 {id}。所有多图作品默认均放入独立文件夹。">
        <input
          type="text"
          value={config.multi_folder_template}
          onChange={(e) => setConfig({ ...config, multi_folder_template: e.target.value })}
          className="w-60 rounded border border-line bg-surface-2 px-2.5 py-1 text-label text-text outline-none focus:border-accent"
        />
      </Field>
      <Field label="多图单页模板" description="必须包含 {page}。">
        <input
          type="text"
          value={config.multi_page_template}
          onChange={(e) => setConfig({ ...config, multi_page_template: e.target.value })}
          className="w-60 rounded border border-line bg-surface-2 px-2.5 py-1 text-label text-text outline-none focus:border-accent"
        />
      </Field>
      <Field label="ZIP 归档模板" description="必须包含 {id}（无需填写 .zip 后缀）。">
        <input
          type="text"
          value={config.archive_template}
          onChange={(e) => setConfig({ ...config, archive_template: e.target.value })}
          className="w-60 rounded border border-line bg-surface-2 px-2.5 py-1 text-label text-text outline-none focus:border-accent"
        />
      </Field>
      <div className="flex flex-wrap items-center justify-end gap-2 border-t border-line pt-3">
        <Button onClick={() => void runPreview()} disabled={saving}>
          预演对存量图库的影响
        </Button>
        <Button variant="primary" onClick={() => void save()} disabled={saving}>
          {saving ? "保存中…" : "保存规则（仅用于新下载）"}
        </Button>
      </div>
      {preview && (
        <p className="mt-2 text-micro text-text-2 tabular-nums">
          存量预演：多图文件夹 {preview.total_multi_file_artworks} 件（符合新阈值待打包 {preview.eligible_to_pack} 件） ·
          ZIP 归档 {preview.total_zip_artworks} 件（低于新阈值待解包 {preview.eligible_to_unpack} 件）
        </p>
      )}
    </SectionCard>
  );
}
