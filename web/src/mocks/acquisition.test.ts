// mock 的区域输出中相关查询的合并：开发模式下能看到合并的条目、重叠标记与重叠对，计数彼此一致；
// 可定位词条按表面形式与等价类规划为查询；参数不同的运行不算同一次运行（拒绝不沿用，不当作未变化）。
import { describe, expect, it, vi } from "vitest";
import type { ItemsProposal, RegionRun } from "../api/types";
import { type RefTerm, type RegionParams, regionOutput } from "./acquisition";
import { installMockDb } from "./node";

const term = (name: string): RefTerm => ({
  name,
  category: "general",
  localizable: true,
  confidence: null,
});
const TERMS = ["bow", "blue_bow", "red_bow", "hair_ornament", "hair_bow", "umbrella"].map(term);
const PARAMS: RegionParams = {
  localizable: true,
  custom: ["neon sign"],
  fixed: [],
  maxBoxes: 2,
  mergeRelated: true,
  overlapIou: 0.8,
};
// hair bow 蕴含 hair ornament；其余只按查询文字判定
const relations = {
  sameClass: (a: string, b: string) => a === b,
  implies: (specific: string, generic: string) =>
    specific === "hair_bow" && generic === "hair_ornament",
};

function run(seed: number, params: Partial<RegionParams> = {}) {
  return regionOutput({
    seed,
    provider: "region:locate-local",
    model: "locate-anything",
    size: { width: 1024, height: 768 },
    terms: TERMS,
    params: { ...PARAMS, ...params },
    maxQueries: 32,
    relations,
  });
}

describe("mock 的区域输出 · 相关查询的合并", () => {
  it("合并到最具体的查询、兄弟只标记；计数与重叠对一致", () => {
    let merged = 0;
    let flagged = 0;
    let pairs = 0;
    for (let seed = 1; seed <= 200; seed++) {
      const out = run(seed);
      const s = out.signals;
      expect(s.merged_boxes).toBe(s.queries.reduce((a, q) => a + q.merged, 0));
      expect(out.entries.length + s.merged_boxes).toBe(out.located.length);
      for (const q of s.queries) {
        const mine = out.entries.filter((e) => e.query.text === q.text).length;
        expect(q.boxes).toBe(mine);
        if (q.merged > 0) expect(s.not_located).not.toContain(q.text.replaceAll(" ", "_"));
      }
      for (const e of out.entries) {
        // 只有比它泛的查询并入：bow 并入 blue bow，hair ornament 并入 hair bow
        for (const h of e.also_matched) {
          expect([
            ["blue bow", "bow"],
            ["red bow", "bow"],
            ["hair bow", "hair ornament"],
          ]).toContainEqual([e.query.text, h.text]);
        }
        merged += e.also_matched.length;
        flagged += e.overlaps.length;
      }
      expect(s.overlap_pairs.map((p) => p.iou)).toEqual(
        [...s.overlap_pairs.map((p) => p.iou)].sort((a, b) => b - a),
      );
      for (const p of s.overlap_pairs) {
        expect(p.iou >= 0.3 || p.ios >= 0.5).toBe(true);
        if (p.relation === "generic") expect(["bow", "hair ornament"]).toContain(p.a.text);
        if (p.a.text === "neon sign" || p.b.text === "neon sign") {
          expect(p.relation).toBe("unrelated");
        }
      }
      pairs += s.overlap_pairs.length;
    }
    expect(merged).toBeGreaterThan(0);
    expect(flagged).toBeGreaterThan(0);
    expect(pairs).toBeGreaterThan(0);
  });

  it("规划：表面形式相同或同一等价类的词条合为一个查询，文字取最先的词条，条目带全部词条", () => {
    const out = regionOutput({
      seed: 7,
      provider: "region:locate-local",
      model: "locate-anything",
      size: { width: 1024, height: 768 },
      terms: ["bow", "school_uniform", "bowknot", "school uniform"].map(term),
      params: { ...PARAMS, custom: [], maxBoxes: 4 },
      maxQueries: 32,
      relations: {
        sameClass: (a, b) =>
          a === b || (["bow", "bowknot"].includes(a) && ["bow", "bowknot"].includes(b)),
        implies: () => false,
      },
    });
    expect(out.signals.queries.map((q) => q.text)).toEqual(["bow", "school uniform"]);
    for (const e of out.located) {
      expect(e.item.terms).toEqual(
        e.query.text === "bow" ? ["bow", "bowknot"] : ["school_uniform", "school uniform"],
      );
    }
    // 没有定位到的查询列出它的全部词条
    for (const q of out.signals.queries) {
      if (q.status === "empty") {
        expect(out.signals.not_located).toEqual(
          expect.arrayContaining(
            q.text === "bow" ? ["bow", "bowknot"] : ["school_uniform", "school uniform"],
          ),
        );
      }
    }
  });

  it("关闭合并：条目与框都不变，没有也匹配与重叠标记；重叠对照样记录，结果都是 none", () => {
    for (let seed = 1; seed <= 50; seed++) {
      const out = run(seed, { mergeRelated: false });
      expect(out.entries.map((e) => e.key)).toEqual(out.located.map((e) => e.key));
      expect(out.signals.merged_boxes).toBe(0);
      expect(out.entries.every((e) => e.also_matched.length === 0 && e.overlaps.length === 0)).toBe(
        true,
      );
      expect(out.signals.overlap_pairs.every((p) => p.outcome === "none")).toBe(true);
      expect(out.signals.overlap_pairs.map((p) => p.iou)).toEqual(
        run(seed).signals.overlap_pairs.map((p) => p.iou),
      );
    }
  });
});

describe("mock 的区域运行 · 同一次运行", () => {
  it("是否合并、合并时的阈值与框数不同时不算同一次运行：拒绝不沿用、重新建提议；不合并时阈值不计入", async () => {
    const db = installMockDb({
      seedRemote: true,
      seedJobs: false,
      seedCollections: false,
      itemDelayMs: 1,
      remoteDelayMs: 1,
    });
    const ids = db
      .queryAssets({ filter: { status: "active" }, limit: 12 })
      .items.map((a) => a.asset_id);
    const annotate = async (patch: Partial<RegionRun>, targets: string[]) => {
      const job = db.annotate({
        selection: { kind: "ids", ids: targets },
        runs: [
          {
            type: "region",
            provider: "region:locate-local",
            queries: {
              localizable_terms: true,
              custom: ["neon sign", "lamp", "puddle"],
              fixed: ["watermark", "text"],
            },
            max_boxes_per_query: 4,
            merge_related: true,
            overlap_iou: 0.8,
            ...patch,
          },
        ],
      });
      await vi.waitFor(() => expect(db.getJob(job.job_id).status).toBe("done"), {
        timeout: 10_000,
        interval: 5,
      });
    };
    const pending = (id: string) =>
      db.listProposals(id, ["pending"]).find((p): p is ItemsProposal => p.kind === "items");

    await annotate({}, ids);
    const id = ids.find((x) => (pending(x)?.entries.length ?? 0) >= 2);
    if (!id) throw new Error("no asset with two proposed items");
    const first = pending(id) as ItemsProposal;
    const k = first.entries[0]?.key as string;
    db.rejectProposal(first.proposal_id, [k]);

    // 同样的参数：拒绝的条目不再提出，其余与待审的相同，不新建
    await annotate({}, [id]);
    expect(pending(id)?.proposal_id).toBe(first.proposal_id);

    // 不合并：参数不同，拒绝不沿用；新提议没有重叠标记
    await annotate({ merge_related: false }, [id]);
    const off = pending(id) as ItemsProposal;
    expect(off.proposal_id).not.toBe(first.proposal_id);
    expect(off.entries.map((e) => e.key)).toContain(k);
    expect(off.entries.every((e) => e.overlaps.length === 0 && e.also_matched.length === 0)).toBe(
      true,
    );
    // 不合并时阈值不计入：只改阈值仍是同一次运行
    await annotate({ merge_related: false, overlap_iou: 0.9 }, [id]);
    expect(pending(id)?.proposal_id).toBe(off.proposal_id);
    // 合并时阈值与框数都计入
    await annotate({ overlap_iou: 0.9 }, [id]);
    const on = pending(id) as ItemsProposal;
    expect(on.proposal_id).not.toBe(off.proposal_id);
    await annotate({ overlap_iou: 0.9, max_boxes_per_query: 3 }, [id]);
    expect(pending(id)?.proposal_id).not.toBe(on.proposal_id);
  });
});
