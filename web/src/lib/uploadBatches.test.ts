import { describe, expect, it } from "vitest";
import {
  entriesFromFileList,
  mergeUploadEntries,
  planUploadBatches,
  type UploadEntry,
  uploadEntryKey,
} from "./uploadBatches";

function entry(name: string, size: number): UploadEntry {
  return { file: new File([new Uint8Array(size)], name), path: name };
}

describe("上传分批", () => {
  it("顺序保持不变，每批至少一个文件", () => {
    const entries = Array.from({ length: 20 }, (_, i) => entry(`f${i}.png`, 1000 + i * 37));
    const plan = planUploadBatches(entries, 5000);
    expect(plan.oversized).toEqual([]);
    expect(plan.fileCount).toBe(20);
    for (const batch of plan.batches) expect(batch.length).toBeGreaterThan(0);
    expect(plan.batches.flat().map((e) => e.path)).toEqual(entries.map((e) => e.path));
  });

  it("单个文件超过上限时不上传，列为未上传", () => {
    const small = entry("a.png", 100);
    const huge = entry("huge.png", 10_000);
    const plan = planUploadBatches([small, huge, entry("b.png", 100)], 4096);
    expect(plan.oversized.map((e) => e.path)).toEqual(["huge.png"]);
    expect(plan.batches).toHaveLength(1);
    expect(plan.fileCount).toBe(2);
    expect(plan.totalBytes).toBe(200);
  });

  it("刚好放得下的文件单独成批", () => {
    const max = 2048;
    // 不依赖内部的开销估计：二分找出单批能放下的最大文件
    let lo = 1;
    let hi = max;
    while (lo < hi) {
      const mid = Math.ceil((lo + hi) / 2);
      if (planUploadBatches([entry("x.png", mid)], max).oversized.length === 0) lo = mid;
      else hi = mid - 1;
    }
    const plan = planUploadBatches([entry("x.png", lo), entry("y.png", 1)], max);
    expect(plan.oversized).toEqual([]);
    expect(plan.batches.map((b) => b.length)).toEqual([1, 1]);
    expect(planUploadBatches([entry("x.png", lo + 1)], max).oversized).toHaveLength(1);
  });

  it("空列表没有批次", () => {
    expect(planUploadBatches([], 1024)).toEqual({
      batches: [],
      oversized: [],
      totalBytes: 0,
      fileCount: 0,
    });
  });

  it("文件夹选择使用相对路径作为文件名", () => {
    const f = new File(["x"], "0412.png");
    Object.defineProperty(f, "webkitRelativePath", { value: "rain/0412.png" });
    const g = new File(["y"], "single.png");
    expect(entriesFromFileList([f, g]).map((e) => e.path)).toEqual(["rain/0412.png", "single.png"]);
  });
});

describe("mergeUploadEntries", () => {
  const at = (path: string, size: number, lastModified: number): UploadEntry => ({
    file: new File([new Uint8Array(size)], path.split("/").pop() ?? path, { lastModified }),
    path,
  });

  it("不同次选择中的同名文件（大小或修改时间不同）各自保留，顺序不变", () => {
    const merged = mergeUploadEntries(
      [at("a.png", 10, 1), at("b.png", 20, 1)],
      [at("a.png", 11, 1), at("a.png", 10, 2)],
    );
    expect(merged.map((e) => [e.path, e.file.size, e.file.lastModified])).toEqual([
      ["a.png", 10, 1],
      ["b.png", 20, 1],
      ["a.png", 11, 1],
      ["a.png", 10, 2],
    ]);
    expect(new Set(merged.map(uploadEntryKey)).size).toBe(4);
  });

  it("完全相同的文件（同名、同大小、同修改时间）只保留一次", () => {
    const merged = mergeUploadEntries(
      [at("a.png", 10, 1)],
      [at("a.png", 10, 1), at("c.png", 5, 1)],
    );
    expect(merged.map((e) => e.path)).toEqual(["a.png", "c.png"]);
  });
});
