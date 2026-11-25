// 测试用的上传传输层：用 fetch 实现 api/upload.ts 用到的 XMLHttpRequest 子集。
//
// jsdom 的 XHR 把 FormData 交给 MSW 时，MSW 用 Node 的 Request 重新构造请求体，
// 不认识 jsdom 的 File：文件名变成 blob、内容丢失。这里按 RFC 7578 手工编码 multipart，
// 再经 fetch 发出（MSW 能正确拦截），应用代码不变。
import { afterAll, beforeAll, vi } from "vitest";

const encoder = new TextEncoder();

function quote(value: string): string {
  return value.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
}

export async function encodeMultipart(
  form: FormData,
  boundary = "----descrit-test-boundary",
): Promise<{ body: Uint8Array<ArrayBuffer>; contentType: string }> {
  const chunks: Uint8Array[] = [];
  for (const [name, value] of form.entries()) {
    if (typeof value === "string") {
      chunks.push(
        encoder.encode(
          `--${boundary}\r\nContent-Disposition: form-data; name="${quote(name)}"\r\n\r\n${value}\r\n`,
        ),
      );
      continue;
    }
    const file = value as File;
    chunks.push(
      encoder.encode(
        `--${boundary}\r\nContent-Disposition: form-data; name="${quote(name)}"; filename="${quote(file.name)}"\r\nContent-Type: ${file.type || "application/octet-stream"}\r\n\r\n`,
      ),
    );
    chunks.push(new Uint8Array(await file.arrayBuffer()));
    chunks.push(encoder.encode("\r\n"));
  }
  chunks.push(encoder.encode(`--${boundary}--\r\n`));
  const body = new Uint8Array(chunks.reduce((n, c) => n + c.length, 0));
  let off = 0;
  for (const c of chunks) {
    body.set(c, off);
    off += c.length;
  }
  return { body, contentType: `multipart/form-data; boundary=${boundary}` };
}

type Handler = ((e: ProgressEvent) => void) | null;

class FetchXhr {
  status = 0;
  responseText = "";
  responseType: XMLHttpRequestResponseType = "";
  withCredentials = false;
  onload: Handler = null;
  onerror: Handler = null;
  onabort: Handler = null;
  readonly upload: { onprogress: Handler } = { onprogress: null };
  private method = "GET";
  private url = "";
  private controller = new AbortController();

  open(method: string, url: string) {
    this.method = method;
    this.url = url;
  }

  abort() {
    this.controller.abort();
  }

  send(body: FormData | null) {
    void this.run(body);
  }

  private async run(body: FormData | null) {
    const progress = (loaded: number, total: number) =>
      ({ lengthComputable: true, loaded, total }) as ProgressEvent;
    try {
      const encoded = body ? await encodeMultipart(body) : null;
      const total = encoded?.body.byteLength ?? 0;
      this.upload.onprogress?.(progress(0, total));
      const res = await fetch(this.url, {
        method: this.method,
        headers: encoded ? { "Content-Type": encoded.contentType } : undefined,
        body: encoded?.body,
        signal: this.controller.signal,
      });
      this.upload.onprogress?.(progress(total, total));
      this.status = res.status;
      this.responseText = await res.text();
      this.onload?.(progress(total, total));
    } catch {
      if (this.controller.signal.aborted) this.onabort?.(progress(0, 0));
      else this.onerror?.(progress(0, 0));
    }
  }
}

/** 在当前测试文件中用 FetchXhr 替换 XMLHttpRequest，文件结束后还原 */
export function installFetchXhr(): void {
  // MSW 把 XMLHttpRequest 定义为只读属性，直接赋值会失败；stubGlobal 用 defineProperty 替换
  beforeAll(() => {
    vi.stubGlobal("XMLHttpRequest", FetchXhr);
  });
  afterAll(() => {
    vi.unstubAllGlobals();
  });
}
