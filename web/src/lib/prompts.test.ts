// 正文与名称的规范化：首尾空白按 Unicode 的 White_Space 去掉（与服务端一致：U+0085 算，U+FEFF 不算）。
import { describe, expect, it } from "vitest";
import { normalizePresetName, normalizePromptBody, promptBodyProblem } from "./prompts";

describe("提示词的规范化", () => {
  it("换行统一为 LF，去掉首尾的 Unicode 空白", () => {
    expect(normalizePromptBody("\r\n\u3000 Describe.\r\nLine two.\rEnd\u00a0\u2029\u0085")).toBe(
      "Describe.\nLine two.\nEnd",
    );
    expect(normalizePresetName("\u2003简短\u0085")).toBe("简短");
  });

  it("U+FEFF 不是空白：保留，不算控制字符", () => {
    expect(normalizePromptBody("\ufeffDescribe.")).toBe("\ufeffDescribe.");
    expect(promptBodyProblem("\ufeff")).toBeNull();
    expect(normalizePresetName("\ufeff")).toBe("\ufeff");
  });

  it("首尾的 U+0085 去掉之后不再算控制字符；中间的仍然算", () => {
    expect(promptBodyProblem("\u0085Describe.\u0085")).toBeNull();
    expect(promptBodyProblem("Desc\u0085ribe.")).toBe("control");
    expect(promptBodyProblem(" \u3000\n")).toBe("empty");
  });
});
