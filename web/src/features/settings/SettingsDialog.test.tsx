// 设置：关于（版本与数据目录来自 /api/meta，许可是构建事实，即 web/package.json 的 license）；
// M2a 的三个分区：审核（确认后跳到下一张）、模型（运行库、模型表格、测试、重新扫描）、自动填充来源。
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { t } from "../../i18n/zh";
import { getAdvanceAfterConfirm } from "../../lib/reviewPrefs";
import { ui } from "../../shell/uiStore";
import { recordRequests, renderApp } from "../../test/renderApp";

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

describe("设置 · M2a 分区", () => {
  it("审核：「确认后跳到下一张」默认开，关掉后保存在本地", async () => {
    renderApp("/library");
    act(() => ui.openSettings("review"));
    const dialog = await screen.findByRole("dialog", { name: t.settings.sections.review });
    const toggle = within(dialog).getByRole("switch", { name: t.settings.advanceAfterConfirm });
    expect(toggle).toBeChecked();
    await userEvent.setup().click(toggle);
    expect(toggle).not.toBeChecked();
    expect(getAdvanceAfterConfirm()).toBe(false);
    expect(localStorage.getItem("descrit.advanceAfterConfirm")).toBe("false");
  });

  it("模型：运行库、模型表格（状态、默认阈值、词表），测试显示耗时与标签，重新扫描", async () => {
    const { db } = renderApp("/library");
    act(() => ui.openSettings("models"));
    const dialog = await screen.findByRole("dialog", { name: t.settings.sections.models });
    expect(
      await within(dialog).findByText(t.settings.runtimeVersion("1.22.0")),
    ).toBeInTheDocument();
    const rows = await within(dialog).findAllByRole("row");
    // 表头 + 3 个模型
    expect(rows).toHaveLength(4);
    const vit = rows.find((r) => r.textContent?.includes("wd-vit-tagger-v3")) as HTMLElement;
    const eva = rows.find((r) => r.textContent?.includes("eva02")) as HTMLElement;
    expect(eva).toHaveTextContent(t.modelProblem.files_missing);
    expect(within(eva).getByRole("button", { name: t.settings.test })).toBeDisabled();
    expect(vit).toHaveTextContent(t.settings.thresholds(0.35, 0.85));
    expect(vit).toHaveTextContent(t.settings.notImported);
    const user = userEvent.setup();
    await user.click(within(vit).getByRole("button", { name: t.settings.test }));
    expect(
      await within(dialog).findByText(new RegExp(`^${t.executionProvider.cpu} · `)),
    ).toBeInTheDocument();
    // 测试加载了模型：sha256 与已加载随之更新
    await waitFor(() =>
      expect(
        within(dialog)
          .getAllByRole("row")
          .find((r) => r.textContent?.includes("wd-vit-tagger-v3")),
      ).toHaveTextContent("35f23693620b"),
    );
    const rec = recordRequests();
    await user.click(within(dialog).getByRole("button", { name: t.settings.rescan }));
    await waitFor(() =>
      expect(rec.requests.some((r) => r.path === "/api/models/rescan")).toBe(true),
    );
    rec.stop();
    expect(within(dialog).getByText(db.modelsDir)).toBeInTheDocument();
  });

  it("自动填充来源：tags、rating 两行，选项为支持该类型的提供方加「无」，修改后 PATCH", async () => {
    const { db } = renderApp("/library");
    act(() => ui.openSettings("autofill"));
    const dialog = await screen.findByRole("dialog", { name: t.settings.sections.autofill });
    const tags = await within(dialog).findByRole("combobox", {
      name: t.settings.autofillKind.tags,
    });
    await waitFor(() => expect(tags).toHaveValue("builtin:wd14"));
    expect(
      within(tags)
        .getAllByRole("option")
        .map((o) => o.textContent),
    ).toEqual(["builtin:wd14", t.common.noneOption]);
    expect(within(dialog).queryByRole("combobox", { name: /nl|items/ })).toBeNull();
    const rec = recordRequests();
    await userEvent
      .setup()
      .selectOptions(
        within(dialog).getByRole("combobox", { name: t.settings.autofillKind.rating }),
        "",
      );
    await waitFor(() => expect(db.settings().autofill.rating).toBeNull());
    rec.stop();
    expect(rec.requests.find((r) => r.method === "PATCH")?.body).toEqual({
      autofill: { rating: null },
    });
  });
});
