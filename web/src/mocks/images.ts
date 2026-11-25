// mock 用的图像处理：按文件头识别格式、读取宽高、生成缩略图。
// 浏览器中用 canvas 生成 JPEG；没有 canvas 的环境（测试）返回一张固定的小 JPEG。
import type { AssetMime } from "../api/types";
import { rng } from "./prng";

export interface ImageInfo {
  mime: AssetMime;
  width: number;
  height: number;
}

/** 按文件头识别 JPEG / PNG / WebP，并读取宽高（不看扩展名） */
export function sniffImage(buf: ArrayBuffer): ImageInfo | null {
  const b = new Uint8Array(buf);
  const dv = new DataView(buf);
  // PNG
  if (b.length >= 24 && b[0] === 0x89 && b[1] === 0x50 && b[2] === 0x4e && b[3] === 0x47) {
    return { mime: "image/png", width: dv.getUint32(16), height: dv.getUint32(20) };
  }
  // JPEG
  if (b.length >= 4 && b[0] === 0xff && b[1] === 0xd8 && b[2] === 0xff) {
    let i = 2;
    while (i + 9 < b.length) {
      if (b[i] !== 0xff) {
        i += 1;
        continue;
      }
      const marker = b[i + 1] ?? 0;
      if (marker === 0xd8 || marker === 0x01 || (marker >= 0xd0 && marker <= 0xd7)) {
        i += 2;
        continue;
      }
      const len = dv.getUint16(i + 2);
      const isSof =
        marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc;
      if (isSof) {
        const height = dv.getUint16(i + 5);
        const width = dv.getUint16(i + 7);
        if (width > 0 && height > 0) return { mime: "image/jpeg", width, height };
        return null;
      }
      i += 2 + len;
    }
    return null;
  }
  // WebP: RIFF....WEBP
  if (
    b.length >= 30 &&
    b[0] === 0x52 &&
    b[1] === 0x49 &&
    b[2] === 0x46 &&
    b[3] === 0x46 &&
    b[8] === 0x57 &&
    b[9] === 0x45 &&
    b[10] === 0x42 &&
    b[11] === 0x50
  ) {
    const chunk = String.fromCharCode(b[12] ?? 0, b[13] ?? 0, b[14] ?? 0, b[15] ?? 0);
    if (chunk === "VP8X") {
      const w = 1 + ((b[24] ?? 0) | ((b[25] ?? 0) << 8) | ((b[26] ?? 0) << 16));
      const h = 1 + ((b[27] ?? 0) | ((b[28] ?? 0) << 8) | ((b[29] ?? 0) << 16));
      return { mime: "image/webp", width: w, height: h };
    }
    if (chunk === "VP8L") {
      const bits = dv.getUint32(21, true);
      return {
        mime: "image/webp",
        width: (bits & 0x3fff) + 1,
        height: ((bits >> 14) & 0x3fff) + 1,
      };
    }
    if (chunk === "VP8 ") {
      return {
        mime: "image/webp",
        width: dv.getUint16(26, true) & 0x3fff,
        height: dv.getUint16(28, true) & 0x3fff,
      };
    }
    return null;
  }
  return null;
}

/** 1×1 灰色 JPEG（没有 canvas 时的缩略图） */
const TINY_JPEG_BASE64 =
  "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/wAALCAABAAEBAREA/8QAFAABAAAAAAAAAAAAAAAAAAAACf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AKp//2Q==";

export function tinyJpeg(): Uint8Array {
  const bin = atob(TINY_JPEG_BASE64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

/** 只用 OffscreenCanvas（现代浏览器都有；jsdom 没有，测试中走固定图片） */
function hasCanvas(): boolean {
  return typeof OffscreenCanvas !== "undefined";
}

type Ctx = OffscreenCanvasRenderingContext2D;

async function toBlob(
  width: number,
  height: number,
  draw: (ctx: Ctx) => void | Promise<void>,
  type: string,
): Promise<Blob | null> {
  const canvas = new OffscreenCanvas(width, height);
  const ctx = canvas.getContext("2d");
  if (!ctx) return null;
  await draw(ctx);
  return canvas.convertToBlob({ type, quality: 0.85 });
}

/** 缩略图尺寸：长边为 min(size, 原图长边)，不放大 */
export function thumbSize(width: number, height: number, size: number): { w: number; h: number } {
  const long = Math.max(width, height);
  const target = Math.min(size, long);
  const scale = target / long;
  return { w: Math.max(1, Math.round(width * scale)), h: Math.max(1, Math.round(height * scale)) };
}

const PALETTES: [string, string, string][] = [
  ["#1d2b53", "#7e2553", "#ff77a8"],
  ["#0f3057", "#00587a", "#e7e7de"],
  ["#2d1b3d", "#a23b72", "#f18f01"],
  ["#283618", "#606c38", "#dda15e"],
  ["#14213d", "#3a506b", "#fca311"],
  ["#22223b", "#4a4e69", "#c9ada7"],
  ["#03045e", "#0077b6", "#90e0ef"],
  ["#3d0c11", "#9e2a2b", "#e09f3e"],
  ["#1b4332", "#40916c", "#b7e4c7"],
  ["#2b2d42", "#8d99ae", "#edf2f4"],
  ["#432818", "#99582a", "#ffe6a7"],
  ["#240046", "#7b2cbf", "#e0aaff"],
];

/** 合成资源的画面：渐变背景加一个人形剪影（与视觉稿的示意图一致） */
function drawSynthetic(ctx: Ctx, w: number, h: number, seed: number) {
  const r = rng(Math.imul(seed, 2654435761));
  const p = PALETTES[Math.floor(r() * PALETTES.length)] ?? PALETTES[0]!;
  const angle = r() * Math.PI * 2;
  const g = ctx.createLinearGradient(
    w / 2 - (Math.cos(angle) * w) / 2,
    h / 2 - (Math.sin(angle) * h) / 2,
    w / 2 + (Math.cos(angle) * w) / 2,
    h / 2 + (Math.sin(angle) * h) / 2,
  );
  g.addColorStop(0, p[0]);
  g.addColorStop(0.6, p[1]);
  g.addColorStop(1, p[2]);
  ctx.fillStyle = g;
  ctx.fillRect(0, 0, w, h);
  const rx = r();
  const glow = ctx.createRadialGradient(w * rx, h * 0.2, 0, w * rx, h * 0.2, Math.max(w, h) * 0.6);
  glow.addColorStop(0, "rgba(255,255,255,0.35)");
  glow.addColorStop(1, "rgba(255,255,255,0)");
  ctx.fillStyle = glow;
  ctx.fillRect(0, 0, w, h);
  const s = Math.min(w, h);
  const cx = w * (0.4 + r() * 0.2);
  ctx.fillStyle = "rgba(20,20,30,0.55)";
  ctx.beginPath();
  ctx.arc(cx, h * 0.42, s * 0.08, 0, Math.PI * 2);
  ctx.fill();
  const bw = s * 0.22;
  const top = h * 0.52;
  ctx.beginPath();
  ctx.moveTo(cx - bw / 2, h);
  ctx.lineTo(cx - bw / 2, top + bw / 2);
  ctx.quadraticCurveTo(cx - bw / 2, top, cx, top);
  ctx.quadraticCurveTo(cx + bw / 2, top, cx + bw / 2, top + bw / 2);
  ctx.lineTo(cx + bw / 2, h);
  ctx.closePath();
  ctx.fill();
}

export interface RenderSource {
  width: number;
  height: number;
  seed: number;
  /** 上传得到的真实文件内容 */
  blob: Blob | null;
}

async function drawSource(ctx: Ctx, src: RenderSource, w: number, h: number) {
  if (src.blob && typeof createImageBitmap !== "undefined") {
    try {
      const bmp = await createImageBitmap(src.blob);
      ctx.fillStyle = "#808080";
      ctx.fillRect(0, 0, w, h);
      ctx.drawImage(bmp, 0, 0, w, h);
      bmp.close();
      return;
    } catch {
      // 解码失败时退回合成画面
    }
  }
  drawSynthetic(ctx, w, h, src.seed);
}

export async function renderThumbnail(src: RenderSource, size: number): Promise<Uint8Array | Blob> {
  if (!hasCanvas()) return tinyJpeg();
  const { w, h } = thumbSize(src.width, src.height, size);
  const blob = await toBlob(w, h, (ctx) => drawSource(ctx, src, w, h), "image/jpeg");
  return blob ?? tinyJpeg();
}

/** 原图：上传的文件原样返回；合成资源生成一张长边不超过 1600 的图（mock 只做示意） */
export async function renderOriginal(
  src: RenderSource,
  mime: AssetMime,
): Promise<Uint8Array | Blob> {
  if (src.blob) return src.blob;
  if (!hasCanvas()) return tinyJpeg();
  const { w, h } = thumbSize(src.width, src.height, 1600);
  const blob = await toBlob(w, h, (ctx) => drawSynthetic(ctx, w, h, src.seed), mime);
  return blob ?? tinyJpeg();
}
