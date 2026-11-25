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

  it("非接口错误按网络错误显示", () => {
    expect(errorText(new Error("boom"))).toBe(t.errors.byCode.network);
  });
});
