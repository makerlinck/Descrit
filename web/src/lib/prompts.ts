// 提示词预设的规范化与校验（与契约 PromptBody、PromptPresetName 的规则一致），以及运行标注时的预设选择。
import type { PromptPresetSummary, PromptRef } from "../api/types";

export const PROMPT_BODY_MAX = 8000;
export const PROMPT_NAME_MAX = 64;
/** 目前唯一的用途：画面描述 */
export const DESCRIPTION_PURPOSE = "acquire.description" as const;
export const DESCRIPTION_BUILTIN = "builtin:acquire.description";

/** 码点数（字符数）：代理对算一个 */
export function codePointLength(s: string): number {
  let n = 0;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    // 高代理后面跟着低代理时，两个码元算一个字符
    if (c >= 0xd800 && c <= 0xdbff && i + 1 < s.length) {
      const d = s.charCodeAt(i + 1);
      if (d >= 0xdc00 && d <= 0xdfff) i += 1;
    }
    n += 1;
  }
  return n;
}

/**
 * Unicode 的 White_Space（与服务端 Rust 的 str::trim 一致）。与 JS 的 trim 不同：
 * U+0085 算空白，U+FEFF 不算
 */
function isWhiteSpace(c: number): boolean {
  return (
    (c >= 0x09 && c <= 0x0d) ||
    c === 0x20 ||
    c === 0x85 ||
    c === 0xa0 ||
    c === 0x1680 ||
    (c >= 0x2000 && c <= 0x200a) ||
    c === 0x2028 ||
    c === 0x2029 ||
    c === 0x202f ||
    c === 0x205f ||
    c === 0x3000
  );
}

/** 去掉首尾的 Unicode 空白（White_Space 都在 BMP 中，按 UTF-16 码元判断即可） */
export function trimWhiteSpace(s: string): string {
  let start = 0;
  let end = s.length;
  while (start < end && isWhiteSpace(s.charCodeAt(start))) start += 1;
  while (end > start && isWhiteSpace(s.charCodeAt(end - 1))) end -= 1;
  return s.slice(start, end);
}

/** 正文的规范化：CRLF 与单独的 CR 换成 LF，去掉首尾空白 */
export function normalizePromptBody(raw: string): string {
  return trimWhiteSpace(raw.replace(/\r\n?/g, "\n"));
}

/** Unicode 通用类别 Cc：C0、DEL 与 C1 */
function isControl(c: number): boolean {
  return c < 0x20 || (c >= 0x7f && c <= 0x9f);
}

export type PromptBodyProblem = "empty" | "too_long" | "control";

/** 正文的问题（按规范化之后的内容）；没有问题时为 null */
export function promptBodyProblem(raw: string): PromptBodyProblem | null {
  const v = normalizePromptBody(raw);
  if (v.length === 0) return "empty";
  if (codePointLength(v) > PROMPT_BODY_MAX) return "too_long";
  for (let i = 0; i < v.length; i++) {
    const c = v.charCodeAt(i);
    if (c !== 0x0a && c !== 0x09 && isControl(c)) return "control";
  }
  return null;
}

/** 名称的规范化：去掉首尾空白；不合法（空、超过 64 个字符、含控制字符）时为 null */
export function normalizePresetName(raw: string): string | null {
  const v = trimWhiteSpace(raw);
  if (v.length === 0 || codePointLength(v) > PROMPT_NAME_MAX) return null;
  for (let i = 0; i < v.length; i++) if (isControl(v.charCodeAt(i))) return null;
  return v;
}

/** 正文哈希的短形式（界面显示前 8 位） */
export function shortSha(sha256: string): string {
  return sha256.slice(0, 8);
}

/**
 * 运行标注时的预设选择：记住的预设仍存在时沿用，固定的版本超出最新版本时改为跟随最新；
 * 否则回到内置预设、跟随最新
 */
export function resolvePromptChoice(
  remembered: PromptRef | null | undefined,
  presets: readonly PromptPresetSummary[],
): PromptRef {
  const p = remembered ? presets.find((x) => x.preset_id === remembered.preset) : undefined;
  if (!p || !remembered) return { preset: DESCRIPTION_BUILTIN, version: null };
  const v = remembered.version;
  if (p.builtin || v === null || v > p.latest.version)
    return { preset: p.preset_id, version: null };
  return { preset: p.preset_id, version: v };
}

/** 提交时的 prompt：内置预设且跟随最新时省略（服务端默认即为它） */
export function promptForRun(choice: PromptRef): PromptRef | undefined {
  if (choice.preset === DESCRIPTION_BUILTIN && choice.version === null) return undefined;
  return { preset: choice.preset, version: choice.version };
}
