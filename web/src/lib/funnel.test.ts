// 漏斗级别 → AssetFilter（F2「漏斗跳转生成的筛选」）。
import { describe, expect, it } from "vitest";
import type { ProfileAdmission } from "../api/types";
import { libraryPathFor } from "./filterQuery";
import { blockedJumps, funnelFilter, funnelSteps } from "./funnel";

const DS = "01JD0000000000000000000000";
const preset: ProfileAdmission = {
  review_states: ["sampled", "verified"],
  ratings: null,
  require: ["tags"],
};

describe("funnelFilter", () => {
  it("每一级在前一级的基础上加上这一级的条件（审核状态按契约的顺序）", () => {
    const adm: ProfileAdmission = {
      review_states: ["verified", "draft"],
      ratings: ["sensitive", "general"],
      require: ["nl", "tags"],
    };
    expect(funnelFilter(DS, adm, "members")).toEqual({ dataset_id: DS });
    expect(funnelFilter(DS, adm, "state")).toEqual({
      dataset_id: DS,
      review_states: ["draft", "verified"],
    });
    expect(funnelFilter(DS, adm, "rating")).toEqual({
      dataset_id: DS,
      review_states: ["draft", "verified"],
      ratings: ["general", "sensitive"],
    });
    expect(funnelFilter(DS, adm, "required")).toEqual({
      dataset_id: DS,
      review_states: ["draft", "verified"],
      ratings: ["general", "sensitive"],
      has_tags: true,
      has_nl: true,
    });
  });

  it("不限分级时分级级不加条件", () => {
    expect(funnelFilter(DS, preset, "rating")).toEqual(funnelFilter(DS, preset, "state"));
    expect(funnelFilter(DS, preset, "required")).toMatchObject({ has_tags: true });
  });
});

describe("blockedJumps", () => {
  it("审核状态：不在准入集合中的状态", () => {
    expect(blockedJumps(DS, preset, "state")).toEqual([
      {
        reason: "review_state",
        filter: { dataset_id: DS, review_states: ["empty", "draft", "derived"] },
      },
    ]);
    expect(
      blockedJumps(
        DS,
        { ...preset, review_states: ["empty", "draft", "derived", "sampled", "verified"] },
        "state",
      ),
    ).toEqual([]);
  });

  it("分级：没有分级的与分级不在允许范围内的两段；不限时没有", () => {
    const adm = { ...preset, ratings: ["general" as const] };
    expect(blockedJumps(DS, adm, "rating")).toEqual([
      {
        reason: "rating_missing",
        filter: { dataset_id: DS, review_states: ["sampled", "verified"], has_rating: false },
      },
      {
        reason: "rating_excluded",
        filter: {
          dataset_id: DS,
          review_states: ["sampled", "verified"],
          ratings: ["sensitive", "questionable", "explicit"],
        },
      },
    ]);
    // 全部分级都允许：只有「没有分级」
    expect(
      blockedJumps(
        DS,
        { ...preset, ratings: ["general", "sensitive", "questionable", "explicit"] },
        "rating",
      ).map((j) => j.reason),
    ).toEqual(["rating_missing"]);
    expect(blockedJumps(DS, preset, "rating")).toEqual([]);
  });

  it("必需字段：每个缺少的字段一段，带上前两级的条件", () => {
    const adm: ProfileAdmission = {
      review_states: ["verified"],
      ratings: ["general"],
      require: ["tags", "items"],
    };
    expect(blockedJumps(DS, adm, "required")).toEqual([
      {
        reason: "missing_tags",
        filter: {
          dataset_id: DS,
          review_states: ["verified"],
          ratings: ["general"],
          has_tags: false,
        },
      },
      {
        reason: "missing_items",
        filter: {
          dataset_id: DS,
          review_states: ["verified"],
          ratings: ["general"],
          has_items: false,
        },
      },
    ]);
    expect(blockedJumps(DS, { ...preset, require: [] }, "required")).toEqual([]);
  });
});

describe("funnelSteps", () => {
  it("各级的通过数与阻塞数（前一级 − 这一级）", () => {
    const steps = funnelSteps(DS, preset, 120, {
      target_id: DS,
      profile_version: 1,
      state_ok: 80,
      rating_ok: 80,
      admitted: 75,
      unannotated: 0,
      unreviewed: 0,
    });
    expect(steps.map((s) => [s.level, s.count, s.blocked])).toEqual([
      ["members", 120, 0],
      ["state", 80, 40],
      ["rating", 80, 0],
      ["required", 75, 5],
    ]);
  });

  it("跳转地址：资源库带上数据集与 has_* 条件", () => {
    const [jump] = blockedJumps(DS, preset, "required");
    expect(jump && libraryPathFor(jump.filter)).toBe(
      `/library?state=sampled%2Cverified&dataset=${DS}&has_tags=0`,
    );
  });
});
