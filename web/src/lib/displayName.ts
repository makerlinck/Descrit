// 词条名的显示（plan §4.4）：「下划线显示为空格」开启时把 _ 显示为空格，带 verbatim 特征的词条始终原样。
// 只影响显示；存储、提交与词表页（S9）一律用原样的名称。显示词条名的组件都经过这里。
import type { TermTrait } from "../api/types";
import { useUnderscoreAsSpace } from "./reviewPrefs";

export interface DisplayPrefs {
  underscoreAsSpace: boolean;
}

export interface NamedTerm {
  name: string;
  traits?: readonly TermTrait[] | null;
}

export function displayName(term: NamedTerm, prefs: DisplayPrefs): string {
  if (!prefs.underscoreAsSpace || term.traits?.includes("verbatim")) return term.name;
  return term.name.replaceAll("_", " ");
}

/** 当前偏好下的显示函数 */
export function useDisplayName(): (term: NamedTerm) => string {
  const underscoreAsSpace = useUnderscoreAsSpace();
  return (term) => displayName(term, { underscoreAsSpace });
}
