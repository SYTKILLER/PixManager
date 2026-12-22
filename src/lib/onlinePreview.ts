import type { OnlineDetail, OnlineIllust } from "../types/ipc";

type PreviewSource = Pick<OnlineIllust, "illust_id" | "url_square" | "url_medium" | "url_large" | "url_original">;
type Ready = (url: string) => void;

export function selectPreview(item: PreviewSource, quality: "medium" | "large" | "original") {
  const medium = item.url_medium || item.url_square;
  const large = item.url_large || medium;
  // null 专指原图档缺地址，普通缩略图缺失不应触发详情请求。
  const url = quality === "original" ? item.url_original?.trim() || null : quality === "large" ? large : medium;
  return { illustId: item.illust_id, url, large };
}

interface DetailJob {
  started: boolean;
  listeners: Set<Ready>;
}

/** 只调度卡片补图。查看器、图片缓存和下载仍走原来的通道。 */
export function createPreviewLoader(loadDetail: (id: number) => Promise<OnlineDetail>) {
  const jobs = new Map<number, DetailJob>();
  let running = 0;
  let cooling = false;

  function pump() {
    if (cooling || running >= 2) return;
    for (const [id, job] of jobs) {
      if (job.started) continue;
      job.started = true;
      running++;
      // 后端另有 API 节流。这里错开 IPC，避免一屏同时排进后端队列，挤占查看器。
      cooling = true;
      setTimeout(() => {
        cooling = false;
        pump();
      }, 400);
      void loadDetail(id).then((detail) => {
        // 仅使用页数完整的原图列表首项，兼容旧版缺页数据。
        return detail.original_urls.length >= detail.page_count ? detail.original_urls[0]?.trim() || "" : "";
      }).catch(() => "").then((url) => {
        running--;
        if (jobs.get(id) === job) jobs.delete(id);
        job.listeners.forEach((notify) => notify(url));
        pump();
      });
      return;
    }
  }

  function subscribe(id: number, notify: Ready) {
    const job = jobs.get(id) ?? { started: false, listeners: new Set<Ready>() };
    jobs.set(id, job);
    job.listeners.add(notify);
    pump();
    return () => {
      job.listeners.delete(notify);
      // 已发出的请求继续合并，快速滚回同一张卡片时不重复发 IPC。
      if (!job.started && job.listeners.size === 0 && jobs.get(id) === job) jobs.delete(id);
    };
  }

  return function observePreview(card: Element, source: ReturnType<typeof selectPreview>, ready: Ready) {
    const { illustId, url, large } = source;
    let unsubscribe: (() => void) | undefined;
    let stopped = false;
    const stop = () => {
      stopped = true;
      observer.disconnect();
      unsubscribe?.();
    };
    const finish = (src: string) => {
      if (stopped) return;
      stop();
      ready(src || large);
    };
    const observer = new IntersectionObserver((entries) => {
      if (stopped) return;
      if (!entries[entries.length - 1]?.isIntersecting) {
        unsubscribe?.();
        unsubscribe = undefined;
      } else if (url !== null) {
        finish(url);
      } else {
        unsubscribe ??= subscribe(illustId, finish);
      }
    }, {
      root: card.closest(".view-scroll"),
      rootMargin: url === null ? "0px" : "240px 0px",
    });
    observer.observe(card);
    return stop;
  };
}
