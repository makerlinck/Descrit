// 错误码的文案：契约中的每个错误码都有文案；未知的错误码按 internal 显示。
import { describe, expect, it } from "vitest";
import { errorLabel } from "../features/jobs/jobText";
import { t } from "../i18n/zh";
import { ApiRequestError } from "./client";
import { errorCodeText, errorText } from "./errorText";
import type { ErrorCode } from "./types";

describe("错误文案", () => {
  it("已知错误码，含 media_too_large", () => {
    expect(errorCodeText("media_too_large")).toBe(t.errors.byCode.media_too_large);
    expect(errorText(new ApiRequestError(400, "media_too_large", "x"))).toBe(
      t.errors.byCode.media_too_large,
    );
    expect(errorLabel({ code: "media_too_large", message: "x" })).toBe(
      t.errors.byCode.media_too_large,
    );
  });

  it("未知错误码与原型上的名称按 internal 显示", () => {
    for (const code of ["teapot", "constructor", "toString", ""]) {
      expect(errorCodeText(code)).toBe(t.errors.byCode.internal);
      expect(errorText(new ApiRequestError(500, code as ErrorCode, "x"))).toBe(
        t.errors.byCode.internal,
      );
      expect(errorLabel({ code: code as ErrorCode, message: "x" })).toBe(t.errors.byCode.internal);
    }
  });

  it("自动获取的错误码：network_error 与 checksum_mismatch 文案明显不同；fetch 任务中 conflict 与 internal 另有文案", () => {
    expect(errorCodeText("network_error")).toBe(t.errors.byCode.network_error);
    expect(errorCodeText("checksum_mismatch")).toBe(t.errors.byCode.checksum_mismatch);
    expect(t.errors.byCode.network_error).not.toBe(t.errors.byCode.checksum_mismatch);
    // 校验不符：内容已丢弃，来源可能被篡改或损坏
    expect(t.errors.byCode.checksum_mismatch).toMatch(/丢弃/);
    expect(t.errors.byCode.checksum_mismatch).toMatch(/篡改或损坏/);
    // 与客户端自己的网络错误（连不上服务器）不同
    expect(t.errors.byCode.network_error).not.toBe(t.errors.byCode.network);
    expect(errorLabel({ code: "checksum_mismatch", message: "x" }, "fetch")).toBe(
      t.errors.byCode.checksum_mismatch,
    );
    expect(errorLabel({ code: "conflict", message: "x" }, "fetch")).toBe(
      t.jobs.fetchError.conflict,
    );
    expect(errorLabel({ code: "internal", message: "x" }, "fetch")).toBe(
      t.jobs.fetchError.internal,
    );
    expect(errorLabel({ code: "conflict", message: "x" }, "import")).toBe(t.errors.byCode.conflict);
  });

  it("非接口错误按网络错误显示", () => {
    expect(errorText(new Error("boom"))).toBe(t.errors.byCode.network);
  });
});
