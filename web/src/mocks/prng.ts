// 确定性的伪随机数与 ID 生成（mock 数据可复现）。

/** mulberry32 */
export function rng(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** 字符串哈希（FNV-1a 32 位） */
export function hash32(s: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return h >>> 0;
}

const HEX = "0123456789abcdef";

/** 64 位小写十六进制（形如 SHA-256，供合成资源使用） */
export function fakeSha256(seed: number): string {
  const r = rng(seed ^ 0x9e3779b9);
  let out = "";
  for (let i = 0; i < 64; i++) out += HEX[Math.floor(r() * 16)];
  return out;
}

const CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/** ULID：48 位毫秒时间 + 80 位随机，Crockford Base32 */
export function ulid(time: number, random: () => number): string {
  let t = Math.max(0, Math.floor(time));
  let timePart = "";
  for (let i = 0; i < 10; i++) {
    timePart = CROCKFORD[t % 32] + timePart;
    t = Math.floor(t / 32);
  }
  let randPart = "";
  for (let i = 0; i < 16; i++) randPart += CROCKFORD[Math.floor(random() * 32)];
  return timePart + randPart;
}

export function isoSeconds(ms: number): string {
  return new Date(ms).toISOString().replace(/\.\d{3}Z$/, "Z");
}

export async function sha256Hex(data: ArrayBuffer): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", data);
  return Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, "0")).join("");
}
