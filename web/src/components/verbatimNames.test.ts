// 词条名按输入原样显示（docs/07 S2「词条按输入原样保存和显示」）：显示词条名的元素不合并连续空格。
// jsdom 不计算 CSS Modules 的样式，这里直接检查各处显示词条名的类是否设置了 white-space: pre（或 pre-wrap）。
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const src = resolve(dirname(fileURLToPath(import.meta.url)), "..");

/** 取某个类的规则体（只看以该类开头的独立规则） */
function rule(file: string, cls: string): string {
  const css = readFileSync(resolve(src, file), "utf8");
  const m = new RegExp(`^\\.${cls} \\{\\n([\\s\\S]*?)^\\}`, "m").exec(css);
  if (!m) throw new Error(`no rule .${cls} in ${file}`);
  return m[1] ?? "";
}

const NAMES: [string, string][] = [
  ["components/TermChip.module.css", "name"],
  ["features/viewer/annotate/Annotate.module.css", "optionName"],
  ["features/viewer/annotate/Annotate.module.css", "optionCreate"],
  ["features/viewer/annotate/Annotate.module.css", "chipMenuTitle"],
  ["features/viewer/annotate/Annotate.module.css", "alias"],
  ["features/library/FilterBar.module.css", "tagChipName"],
  ["features/library/FilterBar.module.css", "tagOptionName"],
  ["features/library/AssetGrid.module.css", "hoverTags"],
];

describe("词条名不合并连续空格", () => {
  it.each(NAMES)("%s .%s", (file, cls) => {
    expect(rule(file, cls)).toMatch(/white-space: pre(-wrap)?;/);
  });
});
