// F4 测量（plan §4.6）：标注模式下
//  ① J / K 切换后基准与提议显示的时间（有预取时，要求 ≤ 200ms）；
//  ② 50 个条目时拖动 bbox 的帧间隔（要求没有超过 25ms 的帧）；
//  ③ 自动补全从输入停止到列表更新的时间（要求 ≤ 250ms，含 120ms 去抖）。
// 被测页面是 mock 构建（vite build --mode mock + vite preview），按键与鼠标都是真实的输入事件。
//
// 用法（在 web/ 下，先启动 mock 预览，同 measure-grid.mjs）：
//   CHROME=/path/to/chromium node scripts/measure-annotate.mjs [base]
import { launch, sleep } from "./cdp.mjs";

const base = process.argv[2] ?? "http://localhost:4173";
const page = await launch({ width: 1600, height: 1000 });
const { send, evaluate } = page;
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

async function waitFor(expr, timeout = 10000) {
  const t0 = Date.now();
  while (Date.now() - t0 < timeout) {
    const v = await evaluate(expr).catch(() => null);
    if (v) return v;
    await sleep(50);
  }
  throw new Error(`timeout: ${expr}`);
}

async function key(k) {
  const ev = {
    key: k,
    code: `Key${k.toUpperCase()}`,
    windowsVirtualKeyCode: k.toUpperCase().charCodeAt(0),
  };
  await send("Input.dispatchKeyEvent", { ...ev, type: "keyDown", text: k });
  await send("Input.dispatchKeyEvent", { ...ev, type: "keyUp" });
}

try {
  await send("Page.addScriptToEvaluateOnNewDocument", {
    source: `localStorage.setItem("descrit.viewerMode", "annotate");`,
  });
  await send("Page.navigate", { url: `${base}/library?mock-assets=3000&mock-idle` });
  await waitFor(
    `!!window.__descritMock && document.querySelectorAll("[data-asset-id]").length > 10`,
  );

  // ---------- ① J / K 切换 ----------
  const start = await evaluate(`(() => {
    const db = window.__descritMock;
    const items = db.queryAssets({ filter: { status: "active" }, limit: 200 }).items;
    return items.slice(5, 60).map((a) => a.asset_id);
  })()`);
  await evaluate(`(() => { history.pushState({}, "", "/library?mock-assets=3000&mock-idle&asset=${start[0]}");
    dispatchEvent(new PopStateEvent("popstate")); })()`);
  await waitFor(`!!document.querySelector('[data-annotate-asset="${start[0]}"]')`);
  await sleep(800);
  // 页面内：记录按键时间，rAF 轮询直到标注面板显示新资源（基准与提议都已到达）
  await evaluate(`(() => {
    window.__switch = [];
    window.addEventListener("keydown", (e) => {
      if (e.key !== "j" && e.key !== "k") return;
      const t0 = performance.now();
      const from = document.querySelector("[data-annotate-asset]")?.getAttribute("data-annotate-asset");
      const tick = () => {
        const el = document.querySelector("[data-annotate-asset]");
        const id = el?.getAttribute("data-annotate-asset");
        if (id && id !== from) window.__switch.push(performance.now() - t0);
        else if (performance.now() - t0 < 5000) requestAnimationFrame(tick);
      };
      requestAnimationFrame(tick);
    }, true);
  })()`);
  for (let i = 0; i < 30; i++) {
    await key(i % 6 === 5 ? "k" : "j");
    await sleep(350);
  }
  const switches = await evaluate("window.__switch");

  // ---------- ② 50 个条目时拖动 bbox ----------
  const target = start[40];
  await evaluate(`(() => {
    const db = window.__descritMock;
    const b = db.getBaseline("${target}");
    const { width: w, height: h } = b.reference_size;
    const items = Array.from({ length: 50 }, (_, i) => {
      const cx = -w / 2 + ((i % 10) + 0.5) * (w / 10);
      const cy = -h / 2 + (Math.floor(i / 10) + 0.5) * (h / 5);
      const bw = w / 14, bh = h / 8;
      return { id: "it_" + (i + 1), label: i % 7 === 3 ? "watermark" : "object", text: "box " + i,
        bbox: [cy - bh / 2, cx - bw / 2, cy + bh / 2, cx + bw / 2].map((v) => Math.round(v * 100) / 100),
        terms: [] };
    });
    db.commitBaseline("${target}", { action: "save_draft", expected_revision: b.revision,
      content: { ...b.content, items } });
    history.pushState({}, "", "/library?mock-assets=3000&mock-idle&asset=${target}");
    dispatchEvent(new PopStateEvent("popstate"));
  })()`);
  await waitFor(`document.querySelectorAll('svg[role=application] g[data-item]').length === 50`);
  await sleep(600);
  const rectOf = `(() => {
    const el = document.querySelector('svg[role=application] g[data-item="it_23"] rect');
    const r = el.getBoundingClientRect();
    return { x: r.left + r.width / 2, y: r.top + r.height / 2, bx: el.getAttribute("x"), by: el.getAttribute("y") };
  })()`;
  const box = await evaluate(rectOf);
  await evaluate(`(() => {
    window.__frames = []; window.__long = [];
    new PerformanceObserver((l) => { for (const e of l.getEntries()) window.__long.push(e.duration); })
      .observe({ type: "longtask", buffered: false });
    let last = performance.now(); window.__rec = true;
    const tick = (t) => { window.__frames.push(t - last); last = t; if (window.__rec) requestAnimationFrame(tick); };
    requestAnimationFrame(tick);
  })()`);
  const ev = { button: "left", clickCount: 1 };
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: box.x, y: box.y });
  await send("Input.dispatchMouseEvent", {
    type: "mousePressed",
    x: box.x,
    y: box.y,
    buttons: 1,
    ...ev,
  });
  const t0 = Date.now();
  let step = 0;
  while (Date.now() - t0 < 3000) {
    step += 1;
    const x = box.x + Math.sin(step / 12) * 120;
    const y = box.y + Math.cos(step / 15) * 80;
    await send("Input.dispatchMouseEvent", {
      type: "mouseMoved",
      x,
      y,
      buttons: 1,
      button: "left",
    });
    await sleep(8);
  }
  await send("Input.dispatchMouseEvent", {
    type: "mouseReleased",
    x: box.x,
    y: box.y,
    buttons: 0,
    ...ev,
  });
  await sleep(200);
  const drag = await evaluate(
    `(() => { window.__rec = false; return { frames: window.__frames.slice(2), long: window.__long, moves: ${step} }; })()`,
  );
  const after = await evaluate(rectOf);
  drag.moved = { from: [box.bx, box.by], to: [after.bx, after.by] };

  // ---------- ③ 自动补全 ----------
  const queries = ["very_lo", "neon", "school", "umbr", "silver", "red_ey", "holding", "jewel"];
  await evaluate(`(() => {
    const input = document.querySelector('[role=combobox][aria-label="添加词条"]');
    window.__acInput = input;
    input.addEventListener("keydown", () => { window.__lastKey = performance.now(); });
  })()`);
  const ac = [];
  for (const q of queries) {
    await evaluate(`(() => { const el = window.__acInput; el.focus(); })()`);
    // 逐键输入，最后一个键之后开始计时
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
    const ms = await evaluate(`new Promise((resolve) => {
      // 从最后一次按键（页面内的 keydown 时间）开始计
      const t0 = window.__lastKey;
      const want = ${J(q)}.toLowerCase().replaceAll(" ", "_");
      const tick = () => {
        const opt = document.querySelector('[role=listbox][aria-label="添加词条"] [role=option]');
        const text = (opt?.textContent ?? "").toLowerCase();
        if (opt && text.includes(want) && !text.startsWith("新建")) resolve(performance.now() - t0);
        else if (performance.now() - t0 > 3000) resolve(-1);
        else requestAnimationFrame(tick);
      };
      tick();
    })`);
    ac.push(ms);
    // 清空输入
    await evaluate(`(() => { const el = window.__acInput; el.select(); })()`);
    await send("Input.dispatchKeyEvent", {
      type: "keyDown",
      key: "Escape",
      code: "Escape",
      windowsVirtualKeyCode: 27,
    });
    await send("Input.dispatchKeyEvent", {
      type: "keyUp",
      key: "Escape",
      code: "Escape",
      windowsVirtualKeyCode: 27,
    });
    await sleep(200);
  }

  const result = {
    browser: page.browser,
    switch_ms: stats(switches),
    drag: {
      frame_ms: stats(drag.frames),
      over25: drag.frames.filter((f) => f > 25).length,
      frames: drag.frames.length,
      long_tasks: drag.long.length,
      moves: drag.moves,
      moved: drag.moved,
    },
    autocomplete_ms: {
      ...stats(ac.filter((x) => x >= 0)),
      failed: ac.filter((x) => x < 0).length,
      raw: ac.map((x) => +x.toFixed(0)),
    },
  };
  console.log(JSON.stringify(result, null, 2));
} finally {
  await page.close();
}
