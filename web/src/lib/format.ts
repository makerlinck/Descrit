// 数值、字节、时间的显示格式。只产出数据形式的字符串，不含说明文字。
import type { AssetMime } from "../api/types";

const intFormat = new Intl.NumberFormat("en-US");

export function formatCount(n: number): string {
  return intFormat.format(n);
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let v = bytes / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  const digits = v >= 100 ? 0 : v >= 10 ? 1 : 2;
  return `${v.toFixed(digits)} ${units[i]}`;
}

export function formatPercent(ratio: number): string {
  return `${Math.round(ratio * 100)}%`;
}

const MIME_LABEL: Record<AssetMime, string> = {
  "image/jpeg": "JPEG",
  "image/png": "PNG",
  "image/webp": "WebP",
};

export function formatMime(mime: AssetMime): string {
  return MIME_LABEL[mime];
}

export function formatDimensions(width: number, height: number): string {
  return `${width} × ${height}`;
}

const pad = (n: number) => String(n).padStart(2, "0");

/** 11-24 22:10；不是今年时带年份 */
export function formatDateTime(ts: string, now: Date = new Date()): string {
  const d = new Date(ts);
  const md = `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
  return d.getFullYear() === now.getFullYear() ? md : `${d.getFullYear()}-${md}`;
}

/** 14:02 */
export function formatTime(ts: string): string {
  const d = new Date(ts);
  return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** 14:02:31（本次会话中的请求时间） */
export function formatClock(ms: number): string {
  const d = new Date(ms);
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

/** 秒数 → 数据形式的时长：45s、6m、1h 20m（单位符号由 i18n 提供） */
export function splitDuration(seconds: number): { h: number; m: number; s: number } {
  const total = Math.max(0, Math.round(seconds));
  return { h: Math.floor(total / 3600), m: Math.floor((total % 3600) / 60), s: total % 60 };
}

export function shortHash(id: string): string {
  return id.slice(0, 8);
}

/** 版本的短形式：提交哈希（12 位以上的十六进制）取前 7 位，版本号（如 1.32.0）原样 */
export function shortVersion(version: string): string {
  return /^[0-9a-f]{12,}$/.test(version) ? version.slice(0, 7) : version;
}
