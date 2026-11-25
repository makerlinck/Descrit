// 当前资源库视图：范围来自路由，筛选与排序来自地址栏参数。
//
// 写地址栏时以路由「当前」的地址为准，不用渲染时的快照（见 lib/currentLocation）：例如点侧栏的
// verified 之后立即加入词条，按渲染时的筛选条件写回会丢掉 state、把侧栏清除的词条加回来。
// 因此筛选的修改以函数表达（基于当前的筛选条件），调用时读取当前地址再计算。
import { useCallback, useMemo } from "react";
import { useLocation, useNavigate, useParams, useSearchParams } from "react-router";
import type { AssetSort } from "../../api/types";
import { useCurrentLocation } from "../../lib/currentLocation";
import {
  type LibraryFilter,
  type LibraryScope,
  type LibraryView,
  parseFilterParams,
  scopePath,
  writeFilterParams,
} from "../../lib/filterQuery";

/** 筛选条件的修改：新的条件，或基于当前条件计算新条件的函数 */
export type FilterUpdate = LibraryFilter | ((current: LibraryFilter) => LibraryFilter);

export function useLibraryView() {
  const { collectionId } = useParams();
  const { pathname } = useLocation();
  const [params] = useSearchParams();
  const navigate = useNavigate();
  const currentLocation = useCurrentLocation();

  const scope = useMemo<LibraryScope>(() => {
    if (collectionId) return { kind: "collection", collectionId };
    if (pathname.startsWith("/library/trash")) return { kind: "trash" };
    return { kind: "all" };
  }, [collectionId, pathname]);

  const search = params.toString();
  const parsed = useMemo(() => parseFilterParams(new URLSearchParams(search)), [search]);
  const view = useMemo<LibraryView>(
    () => ({ scope, filter: parsed.filter, sort: parsed.sort }),
    [scope, parsed],
  );
  const openAssetId = params.get("asset");

  /** 当前地址的路径、参数与筛选条件；已经离开资源库时为 null（不再写地址栏） */
  const current = useCallback(() => {
    const loc = currentLocation();
    if (!loc.pathname.startsWith("/library")) return null;
    const p = new URLSearchParams(loc.search);
    return { pathname: loc.pathname, params: p, ...parseFilterParams(p) };
  }, [currentLocation]);

  const setFilter = useCallback(
    (update: FilterUpdate, sort?: AssetSort) => {
      const cur = current();
      if (!cur) return;
      const filter = typeof update === "function" ? update(cur.filter) : update;
      const next = writeFilterParams(cur.params, filter, sort ?? cur.sort);
      next.delete("asset");
      const q = next.toString();
      navigate(`${cur.pathname}${q ? `?${q}` : ""}`, { replace: true });
    },
    [navigate, current],
  );

  const setSort = useCallback((sort: AssetSort) => setFilter((f) => f, sort), [setFilter]);

  /** 切换范围（侧栏）。不给出筛选条件时保留当前的筛选条件 */
  const goScope = useCallback(
    (next: LibraryScope, filter?: LibraryFilter) => {
      const cur = current();
      if (!cur) return;
      const p = writeFilterParams(new URLSearchParams(), filter ?? cur.filter, cur.sort);
      const q = p.toString();
      navigate(`${scopePath(next)}${q ? `?${q}` : ""}`);
    },
    [navigate, current],
  );

  return { view, scope, setFilter, setSort, goScope, openAssetId };
}
