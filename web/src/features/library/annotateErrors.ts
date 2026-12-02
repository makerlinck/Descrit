// 运行标注提交失败：模型、LLM 与区域提供方不可用（409）在弹窗内显示并给出设置的入口，其余为轻提示。
import { ApiRequestError } from "../../api/client";
import { errorText } from "../../api/errorText";
import type { ModelProblem } from "../../api/types";
import { t } from "../../i18n/zh";
import type { SettingsSection } from "../../shell/uiStore";

export type AnnotateConflictCode = "model_unavailable" | "llm_unavailable" | "region_unavailable";

export interface AnnotateConflict {
  code: AnnotateConflictCode;
  /** details.provider（远程提供方）；model_unavailable 为提交的模型 id */
  provider: string | null;
  /** details.problem：not_found、credential_missing 或模型的问题 */
  problem: string | null;
  /** 收到的时间：之后重新拉取到的提供方列表才算刷新过 */
  at: number;
}

const CODES: readonly AnnotateConflictCode[] = [
  "model_unavailable",
  "llm_unavailable",
  "region_unavailable",
];

/** 提交的 409：details.provider 缺失时取本次请求中对应的提供方（模型不可用时为模型 id） */
export function annotateConflict(
  e: unknown,
  sent: (code: AnnotateConflictCode) => string | null,
  at = Date.now(),
): AnnotateConflict | null {
  if (!(e instanceof ApiRequestError) || e.status !== 409) return null;
  const code = e.code as AnnotateConflictCode;
  if (!CODES.includes(code)) return null;
  const provider = e.details?.provider;
  const problem = e.details?.problem;
  return {
    code,
    provider: typeof provider === "string" ? provider : sent(code),
    problem: typeof problem === "string" ? problem : null,
    at,
  };
}

/** 不可用时去哪个设置分区 */
export function conflictSection(code: AnnotateConflictCode): SettingsSection {
  return code === "llm_unavailable" ? "llm" : code === "region_unavailable" ? "regions" : "models";
}

/** 问题的文案：凭据缺失、提供方不存在，或模型的问题 */
export function problemText(problem: string | null): string | null {
  if (problem === null) return null;
  if (problem === "credential_missing") return t.annotateDialog.credentialMissing;
  if (problem === "not_found") return t.annotateDialog.providerNotFound;
  return problem in t.modelProblem ? t.modelProblem[problem as ModelProblem] : problem;
}

/** 提交失败的提示：model_unavailable 附上 details.problem 的文案 */
export function annotateErrorText(e: unknown): string {
  if (e instanceof ApiRequestError && e.code === "model_unavailable") {
    const p = e.details?.problem as ModelProblem | undefined;
    if (p && p in t.modelProblem) return `${errorText(e)} · ${t.modelProblem[p]}`;
  }
  return errorText(e);
}
