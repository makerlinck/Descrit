// 预览与 diff 的组件测试（F2）：diff 的视觉编码（删除、插入、改名与字符转换的小标、去重、规则名、产物文本中的斜体）；
// 目标预览页（target 形式、换一组样本为新种子、样本数、跳过与警告的标记）；任务队列中 compile / export 的文字。
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import type { CompileTrace, DatasetPreviewRequest, Job, ProfileConfig } from "../../api/types";
import { t } from "../../i18n/zh";
import { completeConfig } from "../../lib/profileEdit";
import { BASE_OPTS } from "../../test/annotate";
import { buildAndWait, seedDataset } from "../../test/datasets";
import { recordRequests, renderApp } from "../../test/renderApp";
import { jobLabel, jobResultText } from "../jobs/jobText";
import { TraceDiff } from "./TraceDiff";

const config: ProfileConfig = completeConfig({
  admission: { review_states: ["verified"] },
  delete: [{ type: "category", categories: ["artist"], label: "去画师" }],
  insert: [{ type: "constant", tokens: ["trig"], position: "head" }],
});

const trace: CompileTrace = {
  revision: 4,
  review_state: "draft",
  skip_reason: null,
  tags: [
    {
      name: "long_hair",
      deleted_by: [],
      renamed: [],
      transforms: ["underscore"],
      verbatim: false,
      deduplicated: false,
      output: "long hair",
      output_index: 1,
    },
    {
      name: "artist_x",
      deleted_by: [0],
      renamed: [],
      transforms: [],
      verbatim: false,
      deduplicated: false,
      output: null,
      output_index: null,
    },
    {
      name: "old",
      deleted_by: [],
      renamed: [{ reason: "deprecated", from: "old", to: "new" }],
      transforms: [],
      verbatim: false,
      deduplicated: false,
      output: "new",
      output_index: 2,
    },
    {
      name: "long hair",
      deleted_by: [],
      renamed: [],
      transforms: [],
      verbatim: true,
      deduplicated: true,
      output: null,
      output_index: null,
    },
  ],
  items: [{ id: "it_1", label: "watermark", deleted_by: [0] }],
  inserted: [{ token: "trig", rule: 0, position: "head", deduplicated: false, output_index: 0 }],
  text: "trig, long hair, new",
  warnings: ["unreviewed"],
};

describe("TraceDiff", () => {
  it("每种去向一种编码；删除带规则名，改名与字符转换带小标；产物文本中插入为绿色、转换为斜体", () => {
    render(<TraceDiff trace={trace} config={config} />);
    const list = screen.getByRole("list", { name: t.compile.diffLabel });
    const segs = [...list.querySelectorAll("[data-segment]")].map((el) =>
      el.getAttribute("data-segment"),
    );
    expect(segs).toEqual(["insert", "transform", "delete", "rename", "dedupe"]);
    const del = list.querySelector('[data-segment="delete"]') as HTMLElement;
    // 悬停说明只在不朗读的部分上（不与 visually-hidden 的说明重复朗读）
    expect(del.hasAttribute("title")).toBe(false);
    expect(del.querySelector("[aria-hidden][title]")?.getAttribute("title")).toContain("去画师");
    for (const el of list.querySelectorAll("[title]")) {
      expect(el.closest("[aria-hidden]")).not.toBeNull();
    }
    expect(del.className).toMatch(/seg_delete/);
    const ren = list.querySelector('[data-segment="rename"]') as HTMLElement;
    expect(ren.textContent).toContain(`old → new${t.compile.rename.deprecated}`);
    // 评审 #11：删除与插入是 <del> / <ins>；读屏读到去向与规则名（visually-hidden），看得见的小标不朗读
    expect(del.tagName).toBe("DEL");
    expect(within(del).getByText(/去画师/).className).toBe("visually-hidden");
    expect(list.querySelector('[data-segment="insert"]')?.tagName).toBe("INS");
    expect(list.querySelector('[data-segment="dedupe"]')?.tagName).toBe("DEL");
    expect(
      within(ren).getByText(t.compile.rename.deprecated).closest("[aria-hidden]"),
    ).not.toBeNull();
    // verbatim 的词条带 V 小标（docs/07 §2），读屏读「原样」
    const dedupe = list.querySelector('[data-segment="dedupe"]') as HTMLElement;
    expect(within(dedupe).getByText(t.terms.traitBadge.verbatim ?? "V")).toBeInTheDocument();
    expect(dedupe.querySelector(".visually-hidden")?.textContent).toContain(t.terms.trait.verbatim);
    // 删除的区域条目同样是 <del>
    expect(screen.getByText(t.itemLabel.watermark).closest("del")).not.toBeNull();
    const tr = list.querySelector('[data-segment="transform"]') as HTMLElement;
    expect(within(tr).getByText(t.compile.transform.underscore)).toBeInTheDocument();
    expect(within(tr).getByText("→", { exact: false })).toBeInTheDocument();
    // 警告用 draft 的状态色（badgeWarn）
    expect(screen.getByText(t.compile.warning.unreviewed).className).toMatch(/badgeWarn/);
    // 区域条目：删除的条目标红删除线
    expect(screen.getByText(t.itemLabel.watermark).closest("del")?.className).toMatch(/seg_delete/);
    const out = document.querySelector("[data-output-text]") as HTMLElement;
    expect(out.textContent).toBe(trace.text);
    expect(within(out).getByText("trig").className).toMatch(/tokInserted/);
    expect(within(out).getByText("long hair").className).toMatch(/tokChanged/);
    expect(within(out).getByText("new").className).toMatch(/tokChanged/);
  });

  it("跳过的样本只显示跳过原因，没有片段与文本", () => {
    render(
      <TraceDiff
        trace={{
          ...trace,
          skip_reason: "review_state",
          tags: [],
          items: [],
          inserted: [],
          text: null,
          warnings: [],
        }}
      />,
    );
    expect(
      screen.getByText(`${t.compile.outputStatus.skipped} · ${t.compile.skipReason.review_state}`),
    ).toBeInTheDocument();
    expect(screen.queryByRole("list", { name: t.compile.diffLabel })).toBeNull();
    expect(document.querySelector("[data-output-text]")).toBeNull();
  });
});

describe("目标预览页", () => {
  it("target 形式：样本列表与 diff；「换一组样本」带新种子，样本数可选；跳过与警告计数", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    // 成员含未审核的状态：样本中有跳过
    const { dataset, target } = seedDataset(db, { filter: {} });
    const rec = recordRequests();
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}/preview?target=${target.target_id}`);
    });
    const samples = await screen.findByRole("list", { name: t.datasetPreview.samples });
    await waitFor(() => expect(within(samples).getAllByRole("listitem").length).toBe(50));
    const first = rec.requests.find((r) => r.path.endsWith("/preview"));
    await waitFor(() => expect(first?.body).not.toBeNull());
    expect(first?.body).toEqual({
      sample_size: 50,
      target_id: target.target_id,
    } satisfies DatasetPreviewRequest);
    const expected = db.previewDataset(dataset.dataset_id, {
      sample_size: 50,
      target_id: target.target_id,
    });
    const skipped = Object.values(expected.skipped).reduce((n, v) => n + v, 0);
    expect(skipped).toBeGreaterThan(0);
    expect(document.querySelector(`[data-preview-skipped="${skipped}"]`)).not.toBeNull();
    // 跳过的样本在列表中带原因
    const firstSkipped = expected.samples.find((x) => x.trace.skip_reason !== null);
    const reason = firstSkipped?.trace.skip_reason;
    if (!reason) throw new Error("no skipped sample");
    expect(within(samples).getAllByText(t.compile.skipReason[reason]).length).toBeGreaterThan(0);
    // 选中一个样本：右侧为它的 diff
    const user = userEvent.setup();
    const ok = expected.samples.find((x) => x.trace.skip_reason === null);
    if (!ok) throw new Error("no ok sample");
    await user.click(within(samples).getByText(ok.title));
    const detail = await screen.findByRole("region", { name: ok.title });
    expect(detail.querySelector("[data-output-text]")?.textContent).toBe(ok.trace.text);
    await user.click(screen.getByRole("button", { name: t.datasetPreview.reshuffle }));
    await user.selectOptions(
      screen.getByRole("combobox", { name: t.datasetPreview.sampleSize }),
      "20",
    );
    await waitFor(() =>
      expect(
        rec.requests.some(
          (r) =>
            r.path.endsWith("/preview") &&
            (r.body as DatasetPreviewRequest | null)?.sample_size === 20 &&
            typeof (r.body as DatasetPreviewRequest | null)?.seed === "string",
        ),
      ).toBe(true),
    );
    rec.stop();
    await waitFor(() =>
      expect(
        within(screen.getByRole("list", { name: t.datasetPreview.samples })).getAllByRole(
          "listitem",
        ),
      ).toHaveLength(20),
    );
  });

  it("改了目标的绑定之后再打开预览：重新请求，显示新的结果（评审 #3）", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const entity = db.createEntity({ kind: "character", name: "Alice Test" });
    const { dataset, target } = seedDataset(db, {
      preset: "character_lora",
      bindings: { entity: entity.entity_id, trigger: "aaa_trig" },
    });
    const rec = recordRequests();
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}/preview?target=${target.target_id}`);
    });
    await waitFor(() =>
      expect(document.querySelector("[data-output-text]")?.textContent ?? "").toMatch(/aaa_trig/),
    );
    const first = rec.requests.filter((r) => r.path.endsWith("/preview")).length;
    const user = userEvent.setup();
    await user.click(screen.getByRole("link", { name: t.datasets.detailTabs.targets }));
    const card = await screen.findByRole("region", { name: "booru" });
    await user.click(within(card).getByRole("button", { name: t.datasets.edit }));
    const edit = await screen.findByRole("dialog", { name: t.datasets.targets.editTitle });
    const trig = await within(edit).findByRole("textbox", { name: "trigger" });
    await user.clear(trig);
    await user.type(trig, "bbb_trig");
    await user.click(within(edit).getByRole("button", { name: t.datasets.targets.save }));
    await waitFor(() =>
      expect(db.getDataset(dataset.dataset_id).targets[0]?.bindings.trigger).toBe("bbb_trig"),
    );
    await user.click(
      within(await screen.findByRole("region", { name: "booru" })).getByRole("button", {
        name: t.datasets.targets.preview,
      }),
    );
    await waitFor(() =>
      expect(document.querySelector("[data-output-text]")?.textContent ?? "").toMatch(/bbb_trig/),
    );
    rec.stop();
    expect(rec.requests.filter((r) => r.path.endsWith("/preview")).length).toBeGreaterThan(first);
  });

  it("目标有 problems 时只列出问题，不请求预览", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset, target } = seedDataset(db, { preset: "character_lora", targetName: "chara" });
    const rec = recordRequests();
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}/preview?target=${target.target_id}`);
    });
    expect(await screen.findByText(t.datasets.problem.missing_param("entity"))).toBeInTheDocument();
    rec.stop();
    expect(rec.requests.some((r) => r.path.endsWith("/preview"))).toBe(false);
  });
});

describe("任务队列中的 compile 与 export", () => {
  it("类型与对象：「编译 · 数据集 · 目标」；结果：产物 · 跳过 · 缓存命中 · 修补", async () => {
    const { db } = renderApp("/library", BASE_OPTS);
    const { dataset } = seedDataset(db);
    const b = await buildAndWait(db, dataset.dataset_id);
    const job = db.getJob(b.runs[0]?.job_id ?? "") as Job;
    expect(jobLabel(job)).toBe(`${t.jobs.kind.compile} · ${dataset.name} · booru`);
    if (job.result?.kind !== "compile") throw new Error("result");
    const r = job.result;
    expect(jobResultText(job)).toBe(
      t.jobs.compileResult(r.ok + r.patched, r.skipped, r.cache_hits, r.patched, r.failed),
    );
    expect(jobResultText(job)).toMatch(/^产物 \d+ · 跳过 \d+ · 缓存命中 \d+ · 修补 \d+$/);
    const run = b.runs[0];
    if (!run) throw new Error("run");
    const rec = db.createExport(run.run_id, { path: "/srv/descrit/data/exports/a" });
    await waitFor(() => expect(db.getExport(rec.export_id).status).toBe("done"));
    const exportJob = db.getJob(rec.job_id ?? "");
    expect(jobLabel(exportJob)).toBe(`${t.jobs.kind.export} · ${dataset.name} · booru`);
    expect(jobResultText(exportJob)).toMatch(/^导出 \d+ · 跳过 \d+$/);
  });
});
