// 导入参考词库的请求体（M2b 评审 #9）：文件按原始字节发送，不在浏览器中按 UTF-8 解码（GBK 等编码原样到达服务端）。
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { parseMultipart } from "../mocks/multipart";
import { installMockDb, server } from "../mocks/node";
import { installFetchXhr } from "../test/xhrOverFetch";
import type { ReferenceVocabularyImport } from "./types";
import { importReferenceVocabulary } from "./vocab";

installFetchXhr();

describe("导入参考词库", () => {
  it("文件按原始字节发送，options 为 JSON", async () => {
    installMockDb({ itemDelayMs: 0 });
    let received: number[] | null = null;
    let options: unknown = null;
    server.use(
      http.post("*/api/reference-vocabularies", async ({ request }) => {
        const parts = parseMultipart(
          await request.arrayBuffer(),
          request.headers.get("content-type"),
        );
        const file = parts?.find((p) => p.name === "file");
        const opts = parts?.find((p) => p.name === "options");
        received = file ? Array.from(file.data) : null;
        options = opts ? JSON.parse(new TextDecoder().decode(opts.data)) : null;
        return HttpResponse.json(
          { error: { code: "invalid_request", message: "stop" } },
          { status: 400 },
        );
      }),
    );
    // 「雨,0」与「夜,4」的 GBK 编码：不是合法的 UTF-8，按 UTF-8 解码再编码会变成 U+FFFD
    const gbk = [0xd3, 0xea, 0x2c, 0x30, 0x0a, 0xd2, 0xb9, 0x2c, 0x34, 0x0a];
    const file = new File([new Uint8Array(gbk)], "gbk.csv", { type: "text/csv" });
    const opts: ReferenceVocabularyImport = {
      name: "gbk",
      format: "csv",
      enabled: true,
      category_preset: "booru",
    };
    await expect(importReferenceVocabulary(file, opts)).rejects.toBeDefined();
    expect(received).toEqual(gbk);
    expect(options).toEqual(opts);
  });
});
