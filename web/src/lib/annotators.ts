// 标注提供方 id 的解析与显示名：builtin:wd14、llm:<提供方>/<模型键>、region:<提供方>。
import type { Annotator } from "../api/types";

/** LLM 提供方名（llm:<提供方>/<key>）；不是 LLM 时为 null */
export function llmProviderName(provider: string): string | null {
  return /^llm:([^/]+)\//.exec(provider)?.[1] ?? null;
}

/** 区域提供方名（region:<提供方>）；不是区域提供方时为 null */
export function regionProviderName(provider: string): string | null {
  return /^region:(.+)$/.exec(provider)?.[1] ?? null;
}

/** 显示名：llm 为「<提供方> · <模型>」，region 为提供方名（有模型时同 llm），其它为 id */
export function annotatorLabel(a: Pick<Annotator, "provider" | "model">): string {
  const llm = /^llm:([^/]+)\//.exec(a.provider);
  if (llm) return `${llm[1]} · ${a.model ?? a.provider.slice(llm[0].length)}`;
  const region = regionProviderName(a.provider);
  if (region !== null) return a.model ? `${region} · ${a.model}` : region;
  return a.provider;
}
