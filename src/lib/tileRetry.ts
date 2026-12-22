const delays = [5000, 15000, 45000];

// 每个页面持有一份注册表。同一资源的多个卡片各自恢复，底层请求由 onlineImage 合并。
export function createFailedTiles() {
  const entries = new Set<() => void>();
  const listeners = new Set<() => void>();
  const notify = () => listeners.forEach((listener) => listener());

  return {
    count: () => entries.size,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    register(retry: () => void) {
      const entry = () => retry();
      entries.add(entry);
      notify();
      return () => {
        if (entries.delete(entry)) notify();
      };
    },
    retryAll() {
      for (const retry of [...entries]) retry();
    },
  };
}

// 生命周期与单个卡片的资源绑定。隐藏页面或重新请求时只取消定时器，保留已用次数。
export function createTileRetry() {
  let attempts = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  function cancel() {
    clearTimeout(timer);
    timer = undefined;
  }

  return {
    loaded() {
      cancel();
      attempts = 0;
    },
    schedule(retry: (attempt: number) => void) {
      cancel();
      if (attempts < delays.length) {
        timer = setTimeout(() => {
          timer = undefined;
          retry(++attempts);
        }, delays[attempts]);
      }
      return cancel;
    },
  };
}
