// 设置 · 关于：版本与数据目录来自 /api/meta，许可是构建事实（web/package.json 的 license）。
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { act, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { t } from "../../i18n/zh";
import { ui } from "../../shell/uiStore";
import { renderApp } from "../../test/renderApp";

const here = dirname(fileURLToPath(import.meta.url));
const pkg = JSON.parse(readFileSync(resolve(here, "../../../package.json"), "utf8")) as {
  license: string;
};

describe("设置 · 关于", () => {
  it("显示版本、数据目录与许可 Apache-2.0", async () => {
    const { db } = renderApp("/library");
    act(() => ui.openSettings("about"));
    const dialog = await screen.findByRole("dialog", { name: t.settings.sections.about });
    expect(pkg.license).toBe("Apache-2.0");
    const row = (label: string) =>
      within(dialog).getByText(label).closest("div")?.querySelector("dd")?.textContent;
    expect(await within(dialog).findByText(db.meta.version)).toBeInTheDocument();
    expect(row(t.settings.libraryPath)).toBe(db.meta.library_path);
    expect(row(t.settings.license)).toBe("Apache-2.0");
  });
});
