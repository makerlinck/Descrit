// 错误的界面文案：按契约的错误码生成（message 面向开发者，不直接显示）。
// 后端比前端新时可能返回前端还不认识的错误码，此时按 internal 显示。
import { t } from "../i18n/zh";
import { ApiRequestError } from "./client";

/** 错误码的文案；未知的错误码按 internal 处理 */
export function errorCodeText(code: string): string {
  const byCode: Record<string, string> = t.errors.byCode;
  return Object.hasOwn(byCode, code)
    ? (byCode[code] ?? t.errors.byCode.internal)
    : t.errors.byCode.internal;
}

export function errorText(e: unknown): string {
  if (e instanceof ApiRequestError) return errorCodeText(e.code);
  return t.errors.byCode.network;
}
