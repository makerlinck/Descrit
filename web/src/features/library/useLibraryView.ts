// 当前资源库视图：范围来自路由，筛选与排序来自地址栏参数。
import { useCallback, useMemo } from "react";
import { useLocation, useNavigate, useParams, useSearchParams } from "react-router";
import type { AssetSort } from "../../api/types";
import {
  type LibraryFilter,
  type LibraryScope,
  type LibraryView,
  parseFilterParams,
  scopePath,
  writeFilterParams,
} from "../../lib/filterQuery";

export function useLibraryView() {
  const { collectionId } = useParams();
  const { pathname } = useLocation();
  const [params] = useSearchParams();
  const navigate = useNavigate();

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

  const setFilter = useCallback(
    (filter: LibraryFilter, sort: AssetSort = parsed.sort) => {
      const next = writeFilterParams(new URLSearchParams(search), filter, sort);
      next.delete("asset");
      const q = next.toString();
      navigate(`${pathname}${q ? `?${q}` : ""}`, { replace: true });
    },
    [navigate, pathname, search, parsed.sort],
  );

  const setSort = useCallback(
    (sort: AssetSort) => setFilter(parsed.filter, sort),
    [setFilter, parsed.filter],
  );

  /** 切换范围（侧栏）。keepFilter 为 false 时清除筛选条件 */
  const goScope = useCallback(
    (next: LibraryScope, filter?: LibraryFilter) => {
      const p = writeFilterParams(new URLSearchParams(), filter ?? parsed.filter, parsed.sort);
      const q = p.toString();
      navigate(`${scopePath(next)}${q ? `?${q}` : ""}`);
    },
    [navigate, parsed.filter, parsed.sort],
  );

  return { view, scope, setFilter, setSort, goScope, openAssetId };
}
