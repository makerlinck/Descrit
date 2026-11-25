// 任务中心：已结束的任务可以移除（DELETE /api/jobs/{job_id}），处理中的任务没有「移除」。
import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { t } from "../../i18n/zh";
import { renderApp } from "../../test/renderApp";

const rowOf = (subject: string) =>
  screen.queryAllByRole("row").find((r) => within(r).queryByText(subject)) ?? null;

describe("任务中心 · 移除", () => {
  it("移除已结束的任务；处理中的任务没有「移除」", async () => {
    renderApp("/jobs", { seedRunningJob: true, itemDelayMs: 60_000 });
    const user = userEvent.setup();
    await waitFor(() => expect(rowOf("/srv/descrit/import/missing")).not.toBeNull());
    const running = rowOf("/srv/descrit/import/rain_city/2026-11") as HTMLElement;
    expect(within(running).queryByRole("button", { name: t.taskQueue.remove })).toBeNull();

    const failed = rowOf("/srv/descrit/import/missing") as HTMLElement;
    await user.click(within(failed).getByRole("button", { name: t.taskQueue.remove }));
    await waitFor(() => expect(rowOf("/srv/descrit/import/missing")).toBeNull());
  });
});
