// 准入漏斗的跳转（plan §4.4）：由目标的准入条件与漏斗的级别生成 AssetFilter（契约 AssetFilter 的
// dataset_id + review_states / ratings / has_rating / has_tags / has_nl / has_items）。
//
// 漏斗依次为：成员 → 审核状态 → 分级 → 必需字段（= 可编译），每一级是前一级的子集。
// AssetFilter 的条件取交集，表达不了并集，所以一级的阻塞可能分成几段：
// - 分级：没有分级的，与分级不在允许范围内的；
// - 必需字段：缺少 tags、缺少 nl、缺少 items 各一段（同一资源可能同时缺少几项）。
import {
  type AssetFilter,
  type ProfileAdmission,
  RATINGS,
  REVIEW_STATES,
  type TargetFunnel,
} from "../api/types";

export type FunnelLevel = "members" | "state" | "rating" | "required";

export const FUNNEL_LEVELS: readonly FunnelLevel[] = ["members", "state", "rating", "required"];

export type BlockReason =
  | "review_state"
  | "rating_missing"
  | "rating_excluded"
  | "missing_tags"
  | "missing_nl"
  | "missing_items";

export interface BlockedJump {
  reason: BlockReason;
  filter: AssetFilter;
}

/** 通过这一级（及之前各级）的成员 */
export function funnelFilter(
  datasetId: string,
  admission: ProfileAdmission,
  level: FunnelLevel,
): AssetFilter {
  const f: AssetFilter = { dataset_id: datasetId };
  if (level === "members") return f;
  f.review_states = REVIEW_STATES.filter((s) => admission.review_states.includes(s));
  if (level === "state") return f;
  if (admission.ratings !== null) f.ratings = RATINGS.filter((r) => admission.ratings?.includes(r));
  if (level === "rating") return f;
  const require = admission.require ?? [];
  if (require.includes("tags")) f.has_tags = true;
  if (require.includes("nl")) f.has_nl = true;
  if (require.includes("items")) f.has_items = true;
  return f;
}

/** 在这一级被挡下的成员（前一级通过、这一级不通过），按原因分段；这一级没有条件时为空 */
export function blockedJumps(
  datasetId: string,
  admission: ProfileAdmission,
  level: FunnelLevel,
): BlockedJump[] {
  switch (level) {
    case "members":
      return [];
    case "state": {
      const others = REVIEW_STATES.filter((s) => !admission.review_states.includes(s));
      if (others.length === 0) return [];
      return [{ reason: "review_state", filter: { dataset_id: datasetId, review_states: others } }];
    }
    case "rating": {
      if (admission.ratings === null) return [];
      const prev = funnelFilter(datasetId, admission, "state");
      const out: BlockedJump[] = [
        { reason: "rating_missing", filter: { ...prev, has_rating: false } },
      ];
      const others = RATINGS.filter((r) => !admission.ratings?.includes(r));
      if (others.length > 0) {
        out.push({ reason: "rating_excluded", filter: { ...prev, ratings: others } });
      }
      return out;
    }
    case "required": {
      const prev = funnelFilter(datasetId, admission, "rating");
      const require = admission.require ?? [];
      const out: BlockedJump[] = [];
      if (require.includes("tags")) {
        out.push({ reason: "missing_tags", filter: { ...prev, has_tags: false } });
      }
      if (require.includes("nl"))
        out.push({ reason: "missing_nl", filter: { ...prev, has_nl: false } });
      if (require.includes("items")) {
        out.push({ reason: "missing_items", filter: { ...prev, has_items: false } });
      }
      return out;
    }
  }
}

export interface FunnelStep {
  level: FunnelLevel;
  /** 通过这一级的成员数 */
  count: number;
  /** 在这一级被挡下的数量（前一级 − 这一级） */
  blocked: number;
  pass: AssetFilter;
  jumps: BlockedJump[];
}

/** 一个目标的漏斗各级（成员数取 DatasetFunnel.members） */
export function funnelSteps(
  datasetId: string,
  admission: ProfileAdmission,
  members: number,
  tf: TargetFunnel,
): FunnelStep[] {
  const counts: Record<FunnelLevel, number> = {
    members,
    state: tf.state_ok,
    rating: tf.rating_ok,
    required: tf.admitted,
  };
  let prev = members;
  return FUNNEL_LEVELS.map((level) => {
    const count = counts[level];
    const step: FunnelStep = {
      level,
      count,
      blocked: level === "members" ? 0 : Math.max(0, prev - count),
      pass: funnelFilter(datasetId, admission, level),
      jumps: blockedJumps(datasetId, admission, level),
    };
    prev = count;
    return step;
  });
}
