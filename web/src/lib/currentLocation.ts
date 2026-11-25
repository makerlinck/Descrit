// 调用时路由的当前地址。
//
// 路由更新以 transition 渲染：地址变了之后、新地址渲染出来之前，紧接着的输入（离散事件优先处理）
// 与之前设下的定时器拿到的还是上一次渲染的 location。按它写回地址栏会丢掉刚做的修改，
// 因此写地址栏时调用这里读取当前地址再计算。
//
// 当前地址来自应用的数据路由（`router.state.location`，导航完成时同步更新，早于 React 渲染）：
// 创建路由的地方（App；测试中的 renderApp）把实例登记到这里。
import { useCallback, useRef } from "react";
import { type DataRouter, type Location, useLocation } from "react-router";

let current: DataRouter | null = null;

/** 登记应用的数据路由；null 取消登记 */
export function setCurrentRouter(router: DataRouter | null) {
  current = router;
}

/** 返回读取当前地址的函数。没有登记路由时退回最近一次渲染的地址 */
export function useCurrentLocation(): () => Location {
  const location = useLocation();
  const rendered = useRef(location);
  rendered.current = location;
  return useCallback(() => current?.state.location ?? rendered.current, []);
}
