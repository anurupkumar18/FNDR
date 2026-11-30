import { describe, expect, it, vi } from "vitest";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

import { fndrAnswer } from "./tauri";

describe("Ask registration handshake", () => {
    it("does not dispatch work when stopped while registration is pending", async () => {
        let register!: (ticket: string) => void;
        invoke.mockReset().mockImplementation((command: string) => command === "fndr_answer_register"
            ? new Promise<string>((resolve) => { register = resolve; })
            : Promise.resolve(undefined));
        let current = true;
        const answer = fndrAnswer("question", undefined, { chat_id: "chat", run_id: "run", isCurrent: () => current });
        await Promise.resolve();
        current = false;
        register("ticket");
        await expect(answer).rejects.toThrow("Answer stopped.");
        expect(invoke.mock.calls.map(([command]) => command)).toEqual(["fndr_answer_register", "fndr_answer_stop"]);
    });

    it("consumes the registered ticket when dispatching work", async () => {
        invoke.mockReset().mockResolvedValueOnce("opaque-ticket").mockResolvedValueOnce({ answer: "ok", policy_stamp: { session: "s", generation: 0 } });
        await fndrAnswer("question", undefined, { chat_id: "chat", run_id: "run", isCurrent: () => true });
        expect(invoke.mock.calls[1][0]).toBe("fndr_answer_run");
        expect(invoke.mock.calls[1][1]).toMatchObject({ chatId: "chat", runId: "run", ticket: "opaque-ticket" });
    });
});
