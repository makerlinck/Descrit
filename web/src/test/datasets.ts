// M3 的组件测试工具：在 MockDb 中用预设新建 profile、数据集与目标，新建构建并等编译完成，
// 修改基准使修补过期。全部直接调用 MockDb（与 HTTP 接口同一套实现）。
import { waitFor } from "@testing-library/react";
import { expect } from "vitest";
import type { AssetFilter, Bindings, Build, BuildCreate, ExportSpec } from "../api/types";
import type { MockDb } from "../mocks/db";

export type PresetId = "booru_tags" | "character_lora";

export function presetConfig(db: MockDb, id: PresetId) {
  const preset = db.profilePresets().items.find((p) => p.preset_id === id);
  if (!preset) throw new Error(`no preset ${id}`);
  return preset;
}

/** profile（取自预设）、数据集（成员为筛选结果中的 active 资源）与一个目标 */
export function seedDataset(
  db: MockDb,
  opts: {
    preset?: PresetId;
    /** profile 的名称（默认为预设名） */
    profileName?: string;
    name?: string;
    filter?: AssetFilter;
    targetName?: string;
    bindings?: Bindings;
    export?: ExportSpec;
  } = {},
) {
  const preset = presetConfig(db, opts.preset ?? "booru_tags");
  const profile = db.createProfile({
    name: opts.profileName ?? preset.name,
    config: preset.config,
  });
  const dataset = db.createDataset({
    name: opts.name ?? "雨夜",
    description: null,
    selection: { kind: "filter", filter: opts.filter ?? { review_states: ["verified"] } },
  });
  const target = db.createTarget(dataset.dataset_id, {
    name: opts.targetName ?? "booru",
    profile_id: profile.profile_id,
    ...(opts.bindings ? { bindings: opts.bindings } : {}),
    ...(opts.export ? { export: opts.export } : {}),
  });
  return { profile, dataset: db.getDataset(dataset.dataset_id), target };
}

/** 新建构建并等全部运行结束 */
export async function buildAndWait(
  db: MockDb,
  datasetId: string,
  body: Partial<BuildCreate> = {},
): Promise<Build> {
  const b = db.createBuild(datasetId, { force: false, ...body });
  await waitFor(() =>
    expect(db.getBuild(b.build_id).runs.every((r) => r.status === "done")).toBe(true),
  );
  return db.getBuild(b.build_id);
}

/** 确认一次修改了词条的基准（新修订，指纹随之变化） */
export function verifyWithTags(db: MockDb, assetId: string, tags: string[]) {
  const base = db.getBaseline(assetId);
  db.commitBaseline(assetId, {
    action: "verify",
    expected_revision: base.revision,
    content: {
      ...base.content,
      tags,
      items: base.content.items.map((it) => ({
        ...it,
        terms: it.terms.filter((x) => tags.includes(x)),
      })),
    },
  });
}

/** 第一个 ok 的产物 */
export function firstOk(db: MockDb, runId: string) {
  const out = db.listOutputs(runId, ["ok"], null, 1, null).items[0];
  if (!out) throw new Error("no ok output");
  return out;
}
