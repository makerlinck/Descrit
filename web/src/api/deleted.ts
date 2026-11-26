// 本客户端删除了的对象（评审 N1）。单独成模块：数据集的失效（datasets.ts）与重连时的全部刷新（hooks.ts）都要用，
// 放在 datasets.ts 中会形成循环引用。
import type { QueryClient } from "@tanstack/react-query";

/**
 * 本客户端删除了的数据集、构建与 profile（ULID 全局唯一，放在一个表里）：请求发出时记为 pending，成功后为 done，
 * 失败时移出（调用方随后让它的查询失效，补上 pending 期间跳过的事件）。两者都让之后的失效跳过它们的查询
 * （服务端随删除推送的 datasets.changed / profiles.changed 可能比 DELETE 的响应先到，仍显示着它的页面否则会以 404
 * 重新拉取）。done 之后详情钩子不再读缓存或请求，直接给出「对象不存在」（返回之前的页面时不把缓存中已删除的对象当作存在）。
 */
const deletedIds = new Map<string, "pending" | "done">();

/** 删除请求发出时（pending）与成功后（done）记下 */
export function markDeleted(id: string, state: "pending" | "done" = "done") {
  deletedIds.set(id, state);
}

/** 删除失败时撤销 */
export function unmarkDeleted(id: string) {
  deletedIds.delete(id);
}

export function isDeletedId(id: unknown): boolean {
  return typeof id === "string" && deletedIds.has(id);
}

/** 删除已经成功 */
export function isDeletedDone(id: string | null): boolean {
  return id !== null && deletedIds.get(id) === "done";
}

/** 测试用 */
export function resetDeletedIds() {
  deletedIds.clear();
}

/**
 * 查询键是否属于已删除的对象：datasets / profiles / exports 键的第三项（数据集或 profile），
 * builds 键的构建或它所属的数据集（按缓存中的构建详情 ["builds", "one", id] 判断），按已删除的数据集筛选的分段计数。
 */
export function isDeletedQuery(qc: QueryClient, key: readonly unknown[]): boolean {
  if (deletedIds.size === 0) return false;
  switch (key[0]) {
    case "datasets":
    case "profiles":
    case "exports":
      return isDeletedId(key[2]);
    case "builds": {
      const buildId = key[2];
      if (typeof buildId !== "string") return false;
      if (isDeletedId(buildId)) return true;
      return isDeletedId(
        qc.getQueryData<{ dataset_id: string }>(["builds", "one", buildId])?.dataset_id,
      );
    }
    case "asset-total":
      return isDeletedId((key[1] as { dataset_id?: string } | null)?.dataset_id);
    default:
      return false;
  }
}
