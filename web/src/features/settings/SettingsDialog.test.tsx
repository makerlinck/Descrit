// 设置：关于（版本与数据目录来自 /api/meta，许可是构建事实，即 web/package.json 的 license）；
// M2a 的三个分区：审核（确认后跳到下一张）、模型（运行库、模型表格、测试、重新扫描）、自动填充来源。
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import type { ModelList, ModelProblem } from "../../api/types";
import { t } from "../../i18n/zh";
import { getAdvanceAfterConfirm } from "../../lib/reviewPrefs";
import { server } from "../../mocks/node";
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
    const table = await within(dialog).findByRole("table", { name: t.settings.modelsCount });
    const rows = await within(table).findAllByRole("row");
    // 表头 + 3 个模型
    expect(rows).toHaveLength(4);
    const vit = rows.find((r) => r.textContent?.includes("wd-vit-tagger-v3")) as HTMLElement;
    const eva = rows.find((r) => r.textContent?.includes("eva02")) as HTMLElement;
    expect(eva).toHaveTextContent(t.modelProblem.files_missing);
    expect(within(eva).getByRole("button", { name: t.settings.test })).toBeDisabled();
    expect(vit).toHaveTextContent(t.settings.thresholds(0.35, 0.85));
    const user = userEvent.setup();
    await user.click(within(vit).getByRole("button", { name: t.settings.test }));
    expect(
      await within(dialog).findByText(new RegExp(`^${t.executionProvider.cpu} · `)),
    ).toBeInTheDocument();
    // 测试加载了模型：sha256 与已加载随之更新
    await waitFor(() =>
      expect(
        within(table)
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

  it("模型：每种问题都有文案；file_rejected（链接到目录外或不是普通文件）显示在状态列", async () => {
    // 契约中的全部 ModelProblem 都有非空文案（新增取值时这里与 zh.ts 的 satisfies 一起提醒）
    const problems: ModelProblem[] = [
      "runtime_missing",
      "runtime_incompatible",
      "files_missing",
      "file_rejected",
      "manifest_invalid",
      "tags_invalid",
      "checksum_mismatch",
      "load_failed",
    ];
    for (const p of problems) expect(t.modelProblem[p]).toBeTruthy();
    const { db } = renderApp("/library");
    server.use(
      http.get("*/api/models", () => {
        const list = db.modelList();
        return HttpResponse.json<ModelList>({
          ...list,
          items: list.items.map((m) =>
            m.model_id.includes("eva02") ? { ...m, problem: "file_rejected" } : m,
          ),
        });
      }),
    );
    act(() => ui.openSettings("models"));
    const dialog = await screen.findByRole("dialog", { name: t.settings.sections.models });
    const eva = await waitFor(() => {
      const row = within(within(dialog).getByRole("table", { name: t.settings.modelsCount }))
        .getAllByRole("row")
        .find((r) => r.textContent?.includes("eva02"));
      expect(row).toBeDefined();
      return row as HTMLElement;
    });
    expect(eva).toHaveTextContent(t.modelProblem.file_rejected);
    expect(within(eva).getByRole("button", { name: t.settings.test })).toBeDisabled();
  });

  it("自动填充来源：没有远程提供方时只有 tags、rating 两行，选项为支持该类型的提供方加「无」，修改后 PATCH", async () => {
    const { db } = renderApp("/library");
    act(() => ui.openSettings("autofill"));
    const dialog = await screen.findByRole("dialog", { name: t.settings.sections.autofill });
    const tags = await within(dialog).findByRole("combobox", {
      name: t.settings.autofillKind.tags,
    });
    await waitFor(() => expect(tags).toHaveValue("builtin:wd14"));
    // 标注提供方列表读到之前不能修改（列表带模拟耗时）
    await waitFor(() => expect(tags).toBeEnabled());
    expect(
      within(tags)
        .getAllByRole("option")
        .map((o) => o.textContent),
    ).toEqual(["builtin:wd14", t.common.noneOption]);
    // 没有 LLM 与区域提供方：nl、items 两行不显示
    expect(within(dialog).getAllByRole("combobox")).toHaveLength(2);
    expect(within(dialog).queryByRole("combobox", { name: t.settings.autofillKind.nl })).toBeNull();
    expect(
      within(dialog).queryByRole("combobox", { name: t.settings.autofillKind.items }),
    ).toBeNull();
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
