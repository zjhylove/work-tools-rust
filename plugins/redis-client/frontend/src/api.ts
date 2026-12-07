declare global {
  interface Window {
    pluginAPI?: {
      call: (pluginId: string, method: string, params?: Record<string, unknown>) => Promise<unknown>;
    };
  }
}

type ApiResult = Record<string, unknown>;

export async function call(method: string, params?: Record<string, unknown>): Promise<ApiResult> {
  // pluginAPI 由宿主引导脚本在插件代码执行前同步注入，无需轮询等待
  const api = window.pluginAPI;
  if (!api) throw new Error('pluginAPI 未初始化');
  const r = await api.call('redis-client', method, params || {});
  return (r ?? {}) as ApiResult;
}
