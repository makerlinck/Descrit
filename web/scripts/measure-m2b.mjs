// F4 测量（M2b plan §4.6）：
//  ① 词表：50 000 个资源库词条的列表滚动、150 000 个参考词条的浏览滚动（要求没有超过 25ms 的帧）；
//  ② 问题队列：100 000 条（已解决的历史问题）只按需分页；
//  ③ 抽检上下文中 J / K 切换（要求 ≤ 200ms）；
//  ④ 选中 500 张后拖动：按下到拖动图像（含张数角标）生成（要求 ≤ 100ms）；
//  ⑤ 含参考建议的补全：从输入停止到建议更新（要求 ≤ 250ms，含 120ms 去抖）。
// 被测页面是 mock 构建（vite build --mode mock + vite preview），滚动、按键与鼠标都是真实的输入事件。
//
// 用法（在 web/ 下，先启动 mock 预览，同 measure-grid.mjs）：
//   CHROME=/path/to/chromium node scripts/measure-m2b.mjs [base]
import { launch, sleep } from "./cdp.mjs";

const base = process.argv[2] ?? "http://localhost:4173";
const page = await launch({ width: 1600, height: 1000 });
const { send, evaluate, on } = page;
const J = JSON.stringify;

const stats = (xs) => {
  const s = [...xs].sort((a, b) => a - b);
  const q = (p) => s[Math.min(s.length - 1, Math.floor(p * s.length))] ?? 0;
  return {
    n: s.length,
    p50: +q(0.5).toFixed(1),
    p95: +q(0.95).toFixed(1),
    max: +(s[s.length - 1] ?? 0).toFixed(1),
  };
};

async function waitFor(expr, timeout = 20000) {
  const t0 = Date.now();
  while (Date.now() - t0 < timeout) {
    const v = await evaluate(expr).catch(() => null);
    if (v) return v;
    await sleep(50);
  }
  throw new Error(`timeout: ${expr}`);
}

async function go(path) {
  await send("Page.navigate", { url: `${base}${path}` });
  await waitFor("document.readyState === 'complete' && !!window.__descritMock");
}

async function key(k, modifiers = 0) {
  const ev = {
    key: k,
    code: k === "Escape" ? "Escape" : `Key${k.toUpperCase()}`,
    windowsVirtualKeyCode: k === "Escape" ? 27 : k.toUpperCase().charCodeAt(0),
    modifiers,
  };
  const text = k.length === 1 && !modifiers ? k : undefined;
  await send("Input.dispatchKeyEvent", { ...ev, type: text ? "keyDown" : "rawKeyDown", text });
  await send("Input.dispatchKeyEvent", { ...ev, type: "keyUp" });
}

async function mouse(p, modifiers = 0) {
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", ...p, modifiers });
  const ev = { ...p, modifiers, button: "left", clickCount: 1 };
  await send("Input.dispatchMouseEvent", { ...ev, type: "mousePressed", buttons: 1 });
  await send("Input.dispatchMouseEvent", { ...ev, type: "mouseReleased", buttons: 0 });
}

/** 元素滚到视口中间后的中心点 */
const center = (expr) =>
  waitFor(`(() => { const el = ${expr}; if (!el) return null; el.scrollIntoView({ block: "center" });
    const r = el.getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })()`);

// 帧间隔与长任务的记录
const startFrames = `(() => {
  window.__frames = []; window.__long = [];
  window.__po = new PerformanceObserver((l) => { for (const e of l.getEntries()) window.__long.push(e.duration); });
  window.__po.observe({ type: "longtask", buffered: false });
  let last = performance.now(); window.__rec = true;
  const tick = (t) => { window.__frames.push(t - last); last = t; if (window.__rec) requestAnimationFrame(tick); };
  requestAnimationFrame(tick);
})()`;
const stopFrames = `(() => { window.__rec = false; window.__po.disconnect();
  return { frames: window.__frames.slice(2), long: window.__long }; })()`;

/**
 * 常速滚动（与 M1 measure-grid 的 steady 相同）：页面内每帧按经过的时间推进 scrollTop，持续 seconds 秒，
 * 统计帧间隔、长任务与列表中的行数（虚拟列表只渲染可见的行）
 */
async function steadyScroll(listSel, seconds = 8, speed = 3000) {
  return evaluate(`(async () => {
    const list = document.querySelector(${J(listSel)});
    const el = list.parentElement;
    const long = [];
    const po = new PerformanceObserver((l) => { for (const e of l.getEntries()) long.push(e.duration); });
    po.observe({ type: "longtask", buffered: false });
    const raf = () => new Promise((r) => requestAnimationFrame(r));
    await raf();
    const top0 = el.scrollTop;
    const deltas = [];
    let maxRows = 0;
    let prev = performance.now();
    const t0 = prev;
    const slow = [];
    const end = prev + ${seconds} * 1000;
    while (performance.now() < end) {
      await raf();
      const now = performance.now();
      deltas.push(now - prev);
      if (now - prev > 25) slow.push([+(prev - t0).toFixed(0), +(now - prev).toFixed(1)]);
      el.scrollTop += (${speed} * (now - prev)) / 1000;
      prev = now;
      maxRows = Math.max(maxRows, list.querySelectorAll("li").length);
    }
    po.disconnect();
    // 慢帧与同时段的接口请求（mock 的处理在页面主线程，计入帧时间）
    const requests = performance.getEntriesByType("resource")
      .filter((e) => e.name.includes("/api/") && e.responseEnd >= t0)
      .map((e) => [+(e.startTime - t0).toFixed(0), +(e.responseEnd - t0).toFixed(0), e.name.split("?")[0].split("/api/")[1]]);
    return { deltas, long, scrolled: el.scrollTop - top0, maxRows, slow, requests };
  })()`).then((r) => ({
    frame_ms: stats(r.deltas.slice(1)),
    over25: r.deltas.slice(1).filter((f) => f > 25).length,
    frames: r.deltas.length - 1,
    long_tasks: r.long.length,
    scrolled_px: Math.round(r.scrolled),
    max_rows_in_dom: r.maxRows,
    slow_frames: r.slow,
    requests: r.requests,
  }));
}

/** 在列表上用滚轮连续滚动 ms 毫秒（每 16ms 一次 CDP mouseWheel），记录帧间隔 */
async function wheelScroll(listSel, ms = 3000, deltaY = 200) {
  const scroller = `document.querySelector(${J(listSel)}).parentElement`;
  const p = await evaluate(`(() => { const r = ${scroller}.getBoundingClientRect();
    return { x: r.left + r.width / 2, y: r.top + Math.min(r.height / 2, 300) }; })()`);
  const top0 = await evaluate(`${scroller}.scrollTop`);
  await evaluate(startFrames);
  const t0 = Date.now();
  let wheels = 0;
  while (Date.now() - t0 < ms) {
    await send("Input.dispatchMouseEvent", { type: "mouseWheel", ...p, deltaX: 0, deltaY });
    wheels += 1;
    await sleep(16);
  }
  await sleep(300);
  const r = await evaluate(stopFrames);
  const top1 = await evaluate(`${scroller}.scrollTop`);
  return {
    frame_ms: stats(r.frames),
    over25: r.frames.filter((f) => f > 25).length,
    frames: r.frames.length,
    long_tasks: r.long.length,
    wheels,
    scrolled_px: Math.round(top1 - top0),
  };
}

const result = { browser: page.browser };

try {
  await send("Page.addScriptToEvaluateOnNewDocument", {
    source: `localStorage.setItem("descrit.viewerMode", "annotate");
      localStorage.setItem("descrit.completionScope", "references");`,
  });

  // ---------- ① 词表 ----------
  await go("/vocab?mock-terms=50000&mock-idle");
  const TERMS = 'ul[aria-label="词条列表"]';
  await waitFor(`document.querySelectorAll('${TERMS} li').length > 10`);
  await sleep(800);
  const termTotal = await evaluate("[...window.__descritMock.terms.all()].length").catch(
    () => null,
  );
  result.vocab_terms = { total: termTotal, steady: await steadyScroll(TERMS) };
  await evaluate(`document.querySelector('${TERMS}').parentElement.scrollTop = 0`);
  await sleep(500);
  result.vocab_terms.wheel = await wheelScroll(TERMS);

  await go("/vocab?mock-refterms=150000&mock-idle");
  await mouse(
    await center(
      `[...document.querySelectorAll("button")].find((b) => b.textContent === "参考词库")`,
    ),
  );
  await mouse(
    await center(
      `[...document.querySelectorAll('ul[aria-label="参考词库列表"] li button')].find((b) => b.textContent.startsWith("danbooru-2024"))`,
    ),
  );
  const REFS = 'ul[aria-label="参考词条"]';
  await waitFor(`document.querySelectorAll('${REFS} li').length > 10`);
  await sleep(800);
  const refTotal = await evaluate(
    `[...window.__descritMock.terms.refs.vocabs.values()].find((v) => v.name === "danbooru-2024").terms.length`,
  );
  result.reference_browse = { total: refTotal, steady: await steadyScroll(REFS) };
  await evaluate(`document.querySelector('${REFS}').parentElement.scrollTop = 0`);
  await sleep(500);
  result.reference_browse.wheel = await wheelScroll(REFS);

  // ---------- ② 问题队列 ----------
  await go("/issues?mock-issues=100000&mock-idle");
  await mouse(
    await center(
      `[...document.querySelectorAll("button")].find((b) => b.textContent === "已解决")`,
    ),
  );
  const ISSUES = 'ul[aria-label="问题列表"]';
  await waitFor(`document.querySelectorAll('${ISSUES} li').length > 10`);
  await sleep(800);
  const issueRequests = `performance.getEntriesByType("resource")
    .filter((e) => e.name.includes("/api/issues?") && e.name.includes("status=resolved")).map((e) => e.name)`;
  const before = await evaluate(issueRequests);
  const scroll = await steadyScroll(ISSUES, 2, 3000);
  const after = await evaluate(issueRequests);
  const limit = Number(new URL(before[0] ?? "http://x/?limit=0").searchParams.get("limit"));
  result.issues = {
    historical_resolved: 100000,
    page_limit: limit,
    requests_on_open: before.length,
    requests_after_scroll: after.length,
    rows_scrolled: Math.round(scroll.scrolled_px / 44),
    ...scroll,
  };

  // ---------- ③ 抽检上下文中的 J / K ----------
  await go("/library?mock-assets=3000&mock-idle");
  await waitFor(`document.querySelectorAll("[data-asset-id]").length > 10`);
  const batch = await evaluate(`(() => {
    const db = window.__descritMock;
    const b = [...db.batches.values()].find((x) => x.status === "open");
    return { id: b.id, members: b.members.length, first: b.members[0].assetId };
  })()`);
  await evaluate(`(() => { history.pushState({}, "", "/library?mock-assets=3000&mock-idle&batch=${batch.id}&asset=${batch.first}");
    dispatchEvent(new PopStateEvent("popstate")); })()`);
  await waitFor(`!!document.querySelector('[data-annotate-asset="${batch.first}"]')`);
  await sleep(800);
  await evaluate(`(() => {
    window.__switch = [];
    window.addEventListener("keydown", (e) => {
      if (e.key !== "j" && e.key !== "k") return;
      const t0 = performance.now();
      const from = document.querySelector("[data-annotate-asset]")?.getAttribute("data-annotate-asset");
      const tick = () => {
        const id = document.querySelector("[data-annotate-asset]")?.getAttribute("data-annotate-asset");
        if (id && id !== from) window.__switch.push(performance.now() - t0);
        else if (performance.now() - t0 < 5000) requestAnimationFrame(tick);
      };
      requestAnimationFrame(tick);
    }, true);
    document.querySelector('[role=dialog][tabindex="-1"]:not([aria-modal])')?.focus();
  })()`);
  for (let i = 0; i < 30; i++) {
    await key(i % 6 === 5 ? "k" : "j");
    await sleep(350);
  }
  result.batch_switch_ms = {
    batch_members: batch.members,
    ...stats(await evaluate("window.__switch")),
  };
  await key("Escape");

  // ---------- ④ 选中 500 张后拖动 ----------
  await go("/library?mock-assets=3000&mock-idle");
  await waitFor(`document.querySelectorAll("[data-asset-index]").length > 10`);
  await sleep(500);
  const card = (i) => `document.querySelector('[data-asset-index="${i}"]')`;
  await mouse(await center(card(0)));
  // 滚到第 500 张（index 499）后 Shift 单击
  await evaluate(`(() => {
    const grid = document.querySelector('[role=listbox][aria-label="资源网格"]');
    let el = grid; while (el && el.scrollHeight <= el.clientHeight) el = el.parentElement;
    window.__gridScroller = el;
  })()`);
  for (let i = 0; i < 60; i++) {
    const found = await evaluate(`!!${card(499)}`);
    if (found) break;
    await evaluate("window.__gridScroller.scrollTop += 1500");
    await sleep(150);
  }
  await mouse(await center(card(499)), 8);
  await waitFor(
    `[...document.querySelectorAll('[role=toolbar]')].some((t) => t.textContent.includes("已选 500 项"))`,
  );
  await evaluate(`(() => {
    window.__drags = [];
    addEventListener("pointerdown", () => { window.__pd = performance.now(); window.__badgeAt = null; }, true);
    new MutationObserver((ms) => {
      for (const m of ms) for (const n of m.addedNodes) {
        if (n.nodeType === 1 && n.parentNode === document.body && n.querySelector?.("img") && n.textContent.includes("500"))
          window.__badgeAt = performance.now();
      }
    }).observe(document.body, { childList: true });
    addEventListener("dragstart", (e) => {
      const start = e.timeStamp;
      requestAnimationFrame(() => {
        window.__drags.push({ press: window.__pd, start, badge: window.__badgeAt, frame: performance.now() });
      });
    });
  })()`);
  await send("Input.setInterceptDrags", { enabled: true });
  const drags = [];
  for (let i = 0; i < 10; i++) {
    const p = await center(card(495 + (i % 5)));
    const intercepted = new Promise((resolve) => {
      const off = on("Input.dragIntercepted", (x) => {
        off();
        resolve(x.data);
      });
    });
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", ...p });
    await send("Input.dispatchMouseEvent", {
      type: "mousePressed",
      ...p,
      button: "left",
      buttons: 1,
      clickCount: 1,
    });
    for (let k = 1; k <= 4; k++) {
      await send("Input.dispatchMouseEvent", {
        type: "mouseMoved",
        x: p.x + k * 4,
        y: p.y + k * 2,
        button: "left",
        buttons: 1,
      });
    }
    const data = await Promise.race([intercepted, sleep(3000).then(() => null)]);
    if (data) {
      await send("Input.dispatchDragEvent", { type: "dragCancel", x: p.x, y: p.y, data });
    }
    await send("Input.dispatchMouseEvent", {
      type: "mouseReleased",
      ...p,
      button: "left",
      buttons: 0,
      clickCount: 1,
    });
    await sleep(300);
    drags.push(!!data);
  }
  await send("Input.setInterceptDrags", { enabled: false });
  const d = await evaluate("window.__drags");
  result.drag_500 = {
    started: drags.filter(Boolean).length,
    press_to_badge_ms: stats(d.filter((x) => x.badge).map((x) => x.badge - x.press)),
    press_to_frame_ms: stats(d.map((x) => x.frame - x.press)),
    dragstart_to_badge_ms: stats(d.filter((x) => x.badge).map((x) => x.badge - x.start)),
  };

  // ---------- ⑤ 含参考建议的补全 ----------
  await go("/library?mock-assets=3000&mock-idle&mock-refterms=150000");
  await waitFor(`document.querySelectorAll("[data-asset-id]").length > 10`);
  const target = await evaluate(
    `window.__descritMock.queryAssets({ filter: { status: "active" }, limit: 20 }).items[7].asset_id`,
  );
  await evaluate(`(() => { history.pushState({}, "", "/library?mock-assets=3000&mock-idle&mock-refterms=150000&asset=${target}");
    dispatchEvent(new PopStateEvent("popstate")); })()`);
  await waitFor(`!!document.querySelector('[role=combobox][aria-label="添加词条"]')`);
  await sleep(800);
  await evaluate(`(() => {
    const input = document.querySelector('[role=combobox][aria-label="添加词条"]');
    window.__acInput = input;
    input.addEventListener("keydown", () => { window.__lastKey = performance.now(); });
  })()`);
  const queries = [
    "holding_b",
    "glowing_la",
    "wet_bri",
    "no_lan",
    "dark_rai",
    "ra",
    "lantern",
    "multiple_b",
    "neon",
    "wet_lantern_1",
  ];
  const ac = [];
  let withRefs = 0;
  for (const q of queries) {
    await evaluate("window.__acInput.focus()");
    for (const ch of q) {
      await send("Input.dispatchKeyEvent", {
        type: "keyDown",
        key: ch,
        text: ch,
        unmodifiedText: ch,
      });
      await send("Input.dispatchKeyEvent", { type: "keyUp", key: ch });
      await sleep(30);
    }
    const r = await evaluate(`new Promise((resolve) => {
      const t0 = window.__lastKey;
      const tick = () => {
        const list = document.querySelector('[role=listbox][aria-label="添加词条"]');
        if (list && list.getAttribute("aria-busy") === "false" && window.__acInput.value === ${J(q)}) {
          const refs = [...list.querySelectorAll("[role=option]")].some((o) => o.textContent.includes("danbooru-2024"));
          resolve({ ms: performance.now() - t0, refs });
        } else if (performance.now() - t0 > 3000) resolve({ ms: -1, refs: false });
        else requestAnimationFrame(tick);
      };
      tick();
    })`);
    ac.push(r.ms);
    if (r.refs) withRefs += 1;
    await evaluate("window.__acInput.select()");
    await key("Escape");
    await sleep(200);
  }
  result.autocomplete_refs_ms = {
    ...stats(ac.filter((x) => x >= 0)),
    failed: ac.filter((x) => x < 0).length,
    with_reference_options: withRefs,
    raw: ac.map((x) => +x.toFixed(0)),
  };

  console.log(JSON.stringify(result, null, 2));
} finally {
  await page.close();
}
