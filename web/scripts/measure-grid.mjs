// F3 测量：mock 模式下 10 万条资源的网格滚动帧时间与分页请求数。
// 只用 Node 自带的 WebSocket 通过 DevTools 协议驱动 Chromium，不引入依赖。
//
// 用法（在 web/ 下）：
//   npx vite build --mode mock && npx vite preview --mode mock --port 4173 &
//   CHROME=/path/to/chrome node scripts/measure-grid.mjs [http://localhost:4173/library?mock-idle]
//
// 场景：
//   steady  以固定速度持续滚动（每帧按经过的时间推进 scrollTop），统计帧间隔与长任务；
//   fling   反复直接跳到已加载内容末尾，统计每次跳转引发的分页请求数与新页渲染耗时。
import { launch } from "./cdp.mjs";

const url = process.argv[2] ?? "http://localhost:4173/library?mock-idle";
const width = Number(process.env.WIDTH ?? 1600);
const height = Number(process.env.HEIGHT ?? 1000);
const speed = Number(process.env.SPEED ?? 3000); // px/s
const seconds = Number(process.env.SECONDS ?? 8);
const flings = Number(process.env.FLINGS ?? 20);

// 页面加载前安装：记录分页请求、长任务
const instrument = `(() => {
  const w = window;
  w.__measure = { queries: [], longTasks: [] };
  const orig = w.fetch.bind(w);
  w.fetch = (input, init) => {
    const u = typeof input === "string" ? input : input.url;
    if (u.includes("/api/assets/query")) w.__measure.queries.push(performance.now());
    return orig(input, init);
  };
  try {
    new PerformanceObserver((list) => {
      for (const e of list.getEntries()) w.__measure.longTasks.push([e.startTime, e.duration]);
    }).observe({ type: "longtask", buffered: true });
  } catch {}
})();`;

const scenario = `(async () => {
  const m = window.__measure;
  const raf = () => new Promise((r) => requestAnimationFrame(r));
  const wait = async (pred, ms = 20000) => {
    const t0 = performance.now();
    while (!pred()) {
      if (performance.now() - t0 > ms) throw new Error("timeout");
      await raf();
    }
  };
  const grid = () => document.querySelector('[role="listbox"]');
  await wait(() => grid() && grid().querySelectorAll('[role="option"]').length > 0);
  const firstCardsAt = performance.now();
  await new Promise((r) => setTimeout(r, 1500));
  const el = grid();
  const initialQueries = m.queries.length;
  const pct = (a, p) => a[Math.min(a.length - 1, Math.floor(p * a.length))];
  const stats = (deltas) => {
    const s = [...deltas].sort((a, b) => a - b);
    return {
      frames: s.length,
      p50: +pct(s, 0.5).toFixed(1),
      p95: +pct(s, 0.95).toFixed(1),
      p99: +pct(s, 0.99).toFixed(1),
      max: +s[s.length - 1].toFixed(1),
      over25ms: s.filter((d) => d > 25).length,
      over50ms: s.filter((d) => d > 50).length,
    };
  };

  // steady
  const lt0 = m.longTasks.length;
  const q0 = m.queries.length;
  const deltas = [];
  let maxCards = 0;
  let prev = performance.now();
  const end = prev + ${seconds} * 1000;
  while (performance.now() < end) {
    await raf();
    const now = performance.now();
    deltas.push(now - prev);
    el.scrollTop += (${speed} * (now - prev)) / 1000;
    prev = now;
    maxCards = Math.max(maxCards, el.querySelectorAll('[role="option"]').length);
  }
  const steadyLong = m.longTasks.slice(lt0);
  const steady = {
    ...stats(deltas),
    distancePx: Math.round(el.scrollTop),
    queries: m.queries.length - q0,
    maxCardsInDom: maxCards,
    longTasks: steadyLong.length,
    longTaskMaxMs: steadyLong.length ? Math.round(Math.max(...steadyLong.map((x) => x[1]))) : 0,
  };

  // fling：每次跳到已加载末尾，等新页渲染出来
  const perJump = [];
  const latency = [];
  for (let i = 0; i < ${flings}; i++) {
    const before = m.queries.length;
    const cards = () => el.querySelectorAll('[role="option"]').length;
    el.scrollTop = el.scrollHeight;
    const t0 = performance.now();
    await wait(() => m.queries.length > before);
    const h0 = el.scrollHeight;
    await wait(() => el.scrollHeight > h0 && cards() > 0);
    latency.push(performance.now() - t0);
    await new Promise((r) => setTimeout(r, 300));
    perJump.push(m.queries.length - before);
  }
  const lastCard = [...el.querySelectorAll('[role="option"]')].pop();
  return {
    viewport: [innerWidth, innerHeight],
    firstCardsMs: Math.round(firstCardsAt),
    initialQueries,
    steady,
    fling: {
      jumps: ${flings},
      queriesPerJump: perJump,
      pageRenderMs: stats(latency),
      loadedThroughIndex: Number(lastCard?.dataset.assetIndex ?? -1),
    },
    heapMB: performance.memory ? Math.round(performance.memory.usedJSHeapSize / 1048576) : null,
    totalQueries: m.queries.length,
  };
})()`;

const page = await launch({ width, height });
try {
  await page.send("Page.addScriptToEvaluateOnNewDocument", { source: instrument });
  await page.send("Page.navigate", { url });
  const result = await page.evaluate(scenario);
  console.log(JSON.stringify({ browser: page.browser, url, speed, ...result }, null, 2));
} finally {
  await page.close();
}
