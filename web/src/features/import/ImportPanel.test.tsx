// 导入面板的组件测试：上传会话、按 max_upload_batch_bytes 分批、超限文件列为未上传、
// 结果中的新增 / 重复 / 失败计数（F2 上传分批，plan §4.3 导入面板）。
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import type { Job, PathImportRequest } from "../../api/types";
import { t } from "../../i18n/zh";
import { formatBytes, formatCount } from "../../lib/format";
import { server } from "../../mocks/node";
import { ui } from "../../shell/uiStore";
import { recordRequests, renderApp } from "../../test/renderApp";
import { installFetchXhr } from "../../test/xhrOverFetch";

// 上传的 files 请求走 XMLHttpRequest；jsdom + MSW 下改用手工编码 multipart 的 fetch 传输
installFetchXhr();

/** 最小的 PNG 头（签名 + IHDR 的宽高），后面用 fill 填充到 size 字节 */
function png(size: number, fill: number, width = 64, height = 48): Uint8Array<ArrayBuffer> {
  const b = new Uint8Array(size).fill(fill);
  b.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52]);
  const dv = new DataView(b.buffer);
  dv.setUint32(16, width);
  dv.setUint32(20, height);
  return b;
}

function count(label: string): string | null {
  const dt = screen.getAllByText(label).find((el) => el.tagName === "DT");
  return dt?.nextElementSibling?.textContent ?? null;
}

describe("导入面板 · 上传", () => {
  it("分批上传、超限文件不上传，处理结束后显示新增 / 重复 / 失败", async () => {
    // 单批上限 2048 字节：每批最多放两个 400 字节的文件；2000 字节的文件放不进任何一批
    renderApp("/library", { maxUploadBatchBytes: 2048, seedJobs: false });
    const dialog = await act(async () => {
      ui.openImport();
      return screen.findByRole("dialog", { name: t.import.title });
    });
    // 等 /api/meta 返回后分批才按真实上限计算
    await waitFor(() => expect(screen.getByRole("button", { name: t.import.start })).toBeDefined());

    const files = [
      new File([png(400, 1)], "a.png", { type: "image/png" }),
      new File([png(400, 2)], "b.png", { type: "image/png" }),
      new File([png(400, 3)], "c.png", { type: "image/png" }),
      new File([png(400, 1)], "a-copy.png", { type: "image/png" }), // 与 a.png 内容相同
      new File(["not an image"], "notes.txt", { type: "text/plain" }),
      // 文件很小，但声明 20000 × 20000 像素，超过服务端上限 → media_too_large
      new File([png(400, 5, 20000, 20000)], "giant.png", { type: "image/png" }),
      new File([png(2000, 4)], "huge.png", { type: "image/png" }),
    ];
    // userEvent.upload 与浏览器一致：处理函数把 value 置空后，input.files 随之清空
    const user = userEvent.setup({ applyAccept: false });
    const input = within(dialog).getByTestId("import-files") as HTMLInputElement;
    await user.upload(input, files);

    await within(dialog).findByText(t.import.batches(3));
    expect(within(dialog).getByText(/^6 个文件/)).toBeInTheDocument();
    expect(
      within(dialog).getByText(t.import.oversizedItem("huge.png", formatBytes(2000))),
    ).toBeInTheDocument();

    const rec = recordRequests();
    await user.click(within(dialog).getByRole("button", { name: t.import.start }));

    await within(dialog).findByText(t.import.result, {}, { timeout: 5000 });
    await waitFor(() => expect(count(t.import.added)).toBe(formatCount(3)));
    expect(count(t.import.duplicates)).toBe(formatCount(1));
    expect(count(t.import.failed)).toBe(formatCount(2));
    expect(count(t.import.notUploaded)).toBe(formatCount(1));
    rec.stop();

    const paths = rec.requests.filter((r) => r.method === "POST").map((r) => r.path);
    expect(paths.filter((p) => p === "/api/imports/uploads")).toHaveLength(1);
    expect(paths.filter((p) => /\/api\/imports\/uploads\/[^/]+\/files$/.test(p))).toHaveLength(3);
    expect(paths.filter((p) => /\/api\/imports\/uploads\/[^/]+\/finish$/.test(p))).toHaveLength(1);
    // 失败明细
    const notes = await within(dialog).findByText("notes.txt");
    expect(notes.parentElement).toHaveTextContent(t.errors.byCode.unsupported_media);
    const giant = await within(dialog).findByText("giant.png");
    expect(giant.parentElement).toHaveTextContent(t.errors.byCode.media_too_large);
  });
});

describe("导入面板 · 上传失败", () => {
  it("一批被拒绝、finish 失败（409）：显示错误，保留未上传的文件", async () => {
    const { db } = renderApp("/library", { maxUploadBatchBytes: 2048, seedJobs: false });
    let filesCalls = 0;
    server.use(
      http.post("*/api/imports/uploads/:session_id/files", () => {
        filesCalls += 1;
        if (filesCalls === 2) {
          return HttpResponse.json(
            { error: { code: "payload_too_large", message: "batch" } },
            { status: 413 },
          );
        }
        return undefined;
      }),
      http.post("*/api/imports/uploads/:session_id/finish", () => {
        for (const job of db.listJobs(null, 10, null).items) {
          if (job.status === "queued") db.cancelJob(job.job_id);
        }
        return HttpResponse.json(
          { error: { code: "conflict", message: "session already finished" } },
          { status: 409 },
        );
      }),
    );
    const dialog = await act(async () => {
      ui.openImport();
      return screen.findByRole("dialog", { name: t.import.title });
    });
    await waitFor(() => expect(screen.getByRole("button", { name: t.import.start })).toBeDefined());
    const user = userEvent.setup({ applyAccept: false });
    await user.upload(
      within(dialog).getByTestId("import-files") as HTMLInputElement,
      [1, 2, 3].map((i) => new File([png(400, i)], `p${i}.png`, { type: "image/png" })),
    );
    await within(dialog).findByText(t.import.batches(2));
    await user.click(within(dialog).getByRole("button", { name: t.import.start }));

    expect(await within(dialog).findByRole("alert")).toHaveTextContent(t.errors.byCode.conflict);
    expect(within(dialog).getByText("p3.png")).toBeInTheDocument();
    expect(
      within(dialog).getAllByText(t.import.notUploaded, { exact: false }).length,
    ).toBeGreaterThan(0);
  });
});

describe("导入面板 · 服务器目录：响应时任务已在运行或已结束", () => {
  // 后端立即开始执行任务；实时事件与响应走不同的连接，结束事件可能先到。
  // 这里让任务先跑完、事件先送达，再返回响应：stale 返回创建时的 running 快照，done 返回最终状态。
  it.each(["stale", "done"] as const)(
    "响应为 %s 快照时，面板、任务队列与轻提示都以结束状态为准",
    async (mode) => {
      const { db } = renderApp("/library", { itemDelayMs: 0, seedJobs: false });
      let jobId = "";
      server.use(
        http.post("*/api/imports/paths", async ({ request }) => {
          const body = (await request.json()) as PathImportRequest;
          const created = db.importPaths(body);
          jobId = created.job_id;
          expect(created.status).toBe("running");
          await waitFor(() => expect(["done", "failed"]).toContain(db.getJob(jobId).status), {
            timeout: 5000,
          });
          await new Promise((r) => setTimeout(r, 100));
          return HttpResponse.json<Job>(mode === "stale" ? created : db.getJob(jobId), {
            status: 202,
          });
        }),
      );

      const dialog = await act(async () => {
        ui.openImport();
        return screen.findByRole("dialog", { name: t.import.title });
      });
      const user = userEvent.setup();
      await user.click(within(dialog).getByRole("button", { name: t.import.serverPath }));
      await within(dialog).findByRole("option", { name: /\/srv\/descrit\/import/ });
      await user.type(within(dialog).getByLabelText(t.import.subPath), `fast_${mode}`);
      await user.click(within(dialog).getByRole("button", { name: t.import.start }));

      await within(dialog).findByText(t.import.result, {}, { timeout: 5000 });
      const job = db.getJob(jobId);
      const result = job.result?.kind === "import" ? job.result : null;
      expect(result).not.toBeNull();
      await waitFor(() => expect(count(t.import.added)).toBe(formatCount(result?.added ?? -1)));
      expect(count(t.import.failed)).toBe(formatCount(result?.failed ?? -1));

      // 轻提示恰好一条
      const title = t.jobs.toastDone(`${t.jobs.kind.import} · /srv/descrit/import/fast_${mode}`);
      await waitFor(() =>
        expect(
          screen.getAllByRole("status").filter((el) => el.textContent?.includes(title)),
        ).toHaveLength(1),
      );

      // 任务队列：不再显示为处理中
      await user.keyboard("{Escape}");
      await user.click(screen.getByRole("button", { name: t.taskQueue.label }));
      const groupName =
        job.progress.failed > 0 ? t.taskQueue.groups.failed : t.taskQueue.groups.processed;
      await waitFor(() => {
        expect(screen.queryByRole("region", { name: t.taskQueue.groups.running })).toBeNull();
        const g = screen.getByRole("region", { name: groupName });
        expect(within(g).getByText(`/srv/descrit/import/fast_${mode}`)).toBeInTheDocument();
      });
    },
  );
});
