// 解析 multipart/form-data（mock 的上传接口使用）。
// 不用 Request.formData()：一是它在 jsdom 测试环境中不可用，二是要原样保留 filename 中的相对路径。

export interface MultipartPart {
  name: string;
  filename: string | null;
  contentType: string | null;
  data: Uint8Array;
}

function indexOf(hay: Uint8Array, needle: Uint8Array, from: number): number {
  const first = needle[0];
  outer: for (let i = from; i <= hay.length - needle.length; i++) {
    if (hay[i] !== first) continue;
    for (let j = 1; j < needle.length; j++) if (hay[i + j] !== needle[j]) continue outer;
    return i;
  }
  return -1;
}

function headerParam(header: string, key: string): string | null {
  const re = new RegExp(`(?:^|[;\\s])${key}\\*?="((?:[^"\\\\]|\\\\.)*)"`, "i");
  const m = re.exec(header);
  if (m?.[1] !== undefined) return m[1].replace(/\\(.)/g, "$1");
  const bare = new RegExp(`(?:^|[;\\s])${key}=([^;\\s]+)`, "i").exec(header);
  return bare?.[1] ?? null;
}

export function parseMultipart(
  body: ArrayBuffer,
  contentType: string | null,
): MultipartPart[] | null {
  const boundary = contentType ? headerParam(contentType, "boundary") : null;
  if (!boundary || !/multipart\/form-data/i.test(contentType ?? "")) return null;
  const bytes = new Uint8Array(body);
  const enc = new TextEncoder();
  const dec = new TextDecoder();
  const delimiter = enc.encode(`--${boundary}`);
  const crlf2 = enc.encode("\r\n\r\n");
  const parts: MultipartPart[] = [];
  let pos = indexOf(bytes, delimiter, 0);
  if (pos < 0) return null;
  while (pos >= 0) {
    let start = pos + delimiter.length;
    // 结尾分隔线 --boundary--
    if (bytes[start] === 0x2d && bytes[start + 1] === 0x2d) break;
    if (bytes[start] === 0x0d && bytes[start + 1] === 0x0a) start += 2;
    const headerEnd = indexOf(bytes, crlf2, start);
    if (headerEnd < 0) return null;
    const headers = dec.decode(bytes.subarray(start, headerEnd));
    const next = indexOf(bytes, delimiter, headerEnd + 4);
    if (next < 0) return null;
    // 内容以 CRLF 结束，后面紧跟分隔线
    const dataEnd =
      next >= 2 && bytes[next - 2] === 0x0d && bytes[next - 1] === 0x0a ? next - 2 : next;
    const disposition = /content-disposition:([^\r\n]*)/i.exec(headers)?.[1] ?? "";
    const type = /content-type:\s*([^\r\n]*)/i.exec(headers)?.[1]?.trim() ?? null;
    parts.push({
      name: headerParam(disposition, "name") ?? "",
      filename: headerParam(disposition, "filename"),
      contentType: type,
      data: bytes.slice(headerEnd + 4, dataEnd),
    });
    pos = next;
  }
  return parts;
}
