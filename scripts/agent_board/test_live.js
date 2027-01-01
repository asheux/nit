// Run with node --test scripts/agent_board/test_live.js. No browser or packages needed.
"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const {
    taskRoutes,
    taskPage,
    assignment,
    matchesTask,
    selfChecked,
    matchesMail,
    selectedBytes,
    stageLabel,
    teamLabel,
    layoutTasks,
    selectClaims,
} = require("./live.js");

test("thousands of tasks keep failures, approvals and focused peers accessible", () => {
    const tasks = Array.from({ length: 5000 }, (_, i) => ({
        id: "t" + i,
        agent_id: "agent-" + i,
        state: "Running",
    }));
    tasks[4999].state = "Failed";
    tasks[4998].state = "Approval";
    tasks[4997].state = "Queued";
    const page = (focus = "", filter = "", q = "") =>
        taskPage(
            tasks,
            (t) => t.state,
            focus,
            new Set([focus, "t4999"]),
            filter,
            q,
            4,
        );
    const ids = (result) => result.items.map((t) => t.id);
    assert.deepEqual(ids(page()), ["t4998", "t4999", "t0", "t1"]);
    assert.equal(page().count, tasks.length);
    assert.deepEqual(ids(page("t4997")), ["t4997", "t4999"]);
    assert.deepEqual(ids(page("", "", "agent-4996")), ["t4996"]);
    assert.equal(page("", "working").count, tasks.length - 2);
    assert.deepEqual(ids(page("", "Queued")), ["t4997"]);
});

test("deep reverse-ordered work and fan-in fit without using the call stack", () => {
    const chain = Array.from({ length: 5000 }, (_, i) => ({
        id: "t" + i,
        deps: i ? ["t" + (i - 1)] : [],
    }));
    const review = { id: "check", deps: chain.map((t) => t.id) };
    const input = [review, ...chain.slice().reverse()];
    const { points, columns } = layoutTasks(input, 980, 540);
    assert.equal(columns.length, input.length);
    assert.equal(points.size, input.length);
    let x = 0;
    for (const task of [...chain, review]) {
        assert.ok(points.get(task.id).x > x);
        x = points.get(task.id).x;
    }
});

test("balanced lanes preserve the best fit for mixed stage sizes", () => {
    const sizes = [2500, 2, 140, 1];
    const tasks = sizes.flatMap((count, i) =>
        Array.from({ length: count }, (_, j) => ({
            id: i + "-" + j,
            deps: i ? [i - 1 + "-0"] : [],
        })),
    );
    for (const [w, h] of [
        [360, 370],
        [1270, 768],
        [1680, 920],
    ]) {
        let best = 0;
        for (let rows = 1; rows <= Math.max(...sizes); rows++) {
            const lanes = sizes.reduce((s, n) => s + Math.ceil(n / rows), 0);
            best = Math.max(
                best,
                Math.min(
                    w / Math.max(w, 670, lanes * 148 + 90),
                    h / Math.max(h, 320, rows * 22 + 68),
                ),
            );
        }
        assert.equal(layoutTasks(tasks, w, h).scale, best);
    }
});

test("a worker callsign labels its own assignment and remains searchable", () => {
    const task = {
        id: "compare",
        agent_id: "gpt-a#mp-pane-00#swarm-mis-001-clone-96",
        callsign: "Arctic Kite",
    };
    const decision = {
        from_agent: "claude-b#swarm-mis-001-clone-04",
        to_agent: task.agent_id,
    };
    assert.equal(assignment(decision, task), "Claude b · 04 → Arctic Kite · GPT-a");
    assert.ok(matchesTask(task, "Running", "", "arctic kite"));
    assert.ok(matchesTask(task, "Running", "", task.agent_id));
});

test("self-check warnings survive retries without requiring a transfer", () => {
    const task = { id: "proof", agent_id: "a", role: "review" };
    const check = { from_agent: "a", to_agent: "a", reason: "Self-check" };
    for (const schedule of [
        undefined,
        [],
        [{ ...check, reason: "Independent check" }],
    ]) {
        task.schedule = schedule;
        assert.equal(selfChecked(task), false);
        assert.equal(matchesTask(task, "Done", "self-checked", ""), false);
        assert.equal(matchesTask(task, "Done", "Done", ""), true);
    }
    task.schedule = [check, { ...check, reason: "Retain context" }];
    assert.equal(selfChecked(task), true);
    assert.ok(matchesTask(task, "Done", "self-checked", "review"));
    assert.ok(!matchesTask(task, "Done", "self-checked", "unknown"));
    assert.ok(!matchesTask(task, "Done", "reassigned", ""));
    task.schedule.unshift({ ...check, from_agent: "b", reason: "Idle worker" });
    assert.ok(matchesTask(task, "Done", "self-checked", ""));
    assert.ok(matchesTask(task, "Done", "reassigned", ""));
});

test("spare workers are separate from the planner and distinct task owners", () => {
    const tasks = ["a", "b", "b"].map((agent_id) => ({ agent_id }));
    const team = { tasks, roster_count: 4 };
    assert.equal(teamLabel({ tasks }), "2 assigned");
    assert.equal(teamLabel(team), "4 agents");
    assert.equal(
        teamLabel({ ...team, spare_workers: 1 }),
        "1 planner · 2 assigned · 1 spare",
    );
    tasks.push({ agent_id: "c" });
    assert.equal(
        teamLabel({ ...team, spare_workers: 0 }),
        "1 planner · 3 assigned · 0 spare",
    );
});

test("drafts lead to a writing stage and mixed checks stay together", () => {
    const label = (...roles) =>
        stageLabel(
            roles.map((role) => ({ role })),
            1,
        );
    const writer = [{ role: "integrate", writes: true }];
    assert.equal(stageLabel(writer, 3, true), "Write");
    assert.equal(stageLabel(writer, 3, false), "integrate");
    assert.equal(label("analyze", "draft"), "analyze + draft");
    assert.equal(label("draft", "draft"), "draft");
    assert.equal(label("check", "review", "test"), "Checks");
    assert.equal(label("propose", "analyze", "integrate"), "Stage 2");
});

test("assignment history preserves the route, distinguishes retries and supports search", () => {
    const task = { id: "r", title: "Check timer", agent_id: "gpt-a" };
    assert.ok(matchesTask(task, "Running", "Running", "timer"));
    assert.ok(!matchesTask(task, "Running", "reassigned", ""));
    const kept = {
        from_agent: "gpt-a",
        to_agent: "gpt-a",
        reason: "Retain context",
        depth: 1,
    };
    task.schedule = [kept];
    assert.equal(assignment(kept), "GPT-a");
    assert.ok(!matchesTask(task, "Running", "reassigned", ""));
    const prior = "claude-b#swarm-mis-001-clone-04";
    const changed = {
        ...kept,
        from_agent: prior,
        reason: "Backend unavailable",
    };
    task.schedule.unshift(changed);
    assert.equal(assignment(changed), "Claude b · 04 → GPT-a");
    for (const q of [prior, "claude b", "backend", "context"])
        assert.ok(matchesTask(task, "Running", "reassigned", q));
    assert.ok(!matchesTask(task, "Running", "Done", "backend"));
    assert.ok(!matchesTask(task, "Running", "reassigned", "idle worker"));
});

test("addressed mail is visible without task output text, including omitted attempts", () => {
    const source = { id: "a", deps: [], agent_id: "worker" };
    const target = {
        id: "b",
        deps: ["a"],
        agent_id: "worker",
        handoffs: [
            {
                from_task: "a",
                dispatch: 1,
                mode: "omitted",
                bytes: 0,
                mail: [{ kind: "question", bytes: 0 }],
            },
            {
                from_task: "a",
                dispatch: 2,
                mode: "omitted",
                bytes: 0,
                mail: [{ kind: "question", bytes: 12 }],
            },
        ],
    };
    const { links, mail } = taskRoutes([source, target]);
    assert.equal(links.length, 1);
    assert.equal(links[0].included, true);
    assert.deepEqual(
        mail.map((m) => [m.from.id, m.to.id, m.dispatch]),
        [
            ["a", "b", 1],
            ["a", "b", 2],
        ],
    );
    assert.ok(matchesMail(mail[0], "omitted", "a"));
    assert.ok(!matchesMail(mail[0], "included", "b"));
    assert.ok(matchesMail(mail[1], "included", "b"));
    assert.ok(matchesMail(mail[1], "question", ""));
    assert.ok(matchesMail({ ...mail[0], kind: "offer" }, "offer", ""));
    assert.ok(!matchesMail(mail[0], "offer", ""));
    assert.ok(!matchesMail(mail[1], "mail", "c"));
    assert.ok(!matchesMail(mail[0], "saved", ""));
    assert.equal(selectedBytes(target.handoffs[1]), 12);
    assert.equal(
        selectedBytes({ bytes: 7, mail: [{ bytes: 5 }, { bytes: 9 }] }),
        21,
    );
});

test("older snapshots, repairs and planned dependencies remain distinct", () => {
    const tasks = [
        { id: "a", deps: [] },
        { id: "b", deps: ["a"] },
        { id: "c", deps: ["b"] },
    ];
    const initial = taskRoutes(tasks);
    assert.equal(initial.mail.length, 0);
    assert.ok(initial.links.every((l) => !l.known && !l.included));
    tasks[1].handoffs = [
        { from_task: "c", dispatch: 2, mode: "findings", bytes: 58 },
    ];
    const { links, mail } = taskRoutes(tasks);
    assert.equal(mail.length, 0);
    assert.deepEqual(
        links.map((l) => [l.from, l.to, l.included]),
        [
            ["a", "b", false],
            ["c", "b", true],
            ["b", "c", false],
        ],
    );
    assert.deepEqual(tasks[1].deps, ["a"]);
});

test("a summary contribution is neither a raw delivery nor an omission", () => {
    const m = { kind: "evidence", bytes: 0, aggregated: true };
    assert.ok(matchesMail(m, "aggregated", ""));
    assert.ok(matchesMail(m, "evidence", ""));
    assert.ok(!matchesMail(m, "omitted", ""));
    assert.ok(!matchesMail(m, "included", ""));
    assert.equal(selectedBytes({ bytes: 0, mail: [m] }), 0);
});

test("claims highlight disputed checks, preserve anonymous numbers and filter by origin", () => {
    const reports = [
        {
            state: "supported",
            claim: "Claim 1",
            sources: ["t1"],
            forwards: 1000,
        },
        { state: "unresolved", claim: "Claim 2", sources: ["t3"], stale: 1 },
        {
            state: "contested",
            sources: ["t1", "t2"],
            claim: "cooldown",
            methods: ["Lua"],
        },
        {
            state: "refuted",
            claim: "Claim 4",
            sources: ["t2"],
            file: "game.py",
        },
    ];
    const names = (filter = "", focus = "", query = "") =>
        selectClaims(reports, filter, focus, query).map((c) => c.claim);
    assert.deepEqual(names(), ["cooldown", "Claim 4", "Claim 2", "Claim 1"]);
    assert.deepEqual(names("", "t2"), ["cooldown", "Claim 4"]);
    assert.deepEqual(names("stale"), ["Claim 2"]);
    assert.deepEqual(names("refuted", "t1"), []);
    assert.deepEqual(names("", "", "game"), ["Claim 4"]);
    assert.deepEqual(names("", "", "lua"), ["cooldown"]);
    assert.equal(reports[0].claim, "Claim 1");
});

test("a wide stage wraps into lanes with a larger display scale than a single column", () => {
    const tasks = Array.from({ length: 160 }, (_, i) => ({
        id: "p" + i,
        deps: [],
    }));
    tasks.push({ id: "writer", deps: tasks.map((t) => t.id) });
    for (const [w, h] of [
        [360, 370],
        [960, 520],
        [1600, 860],
    ]) {
        const { points, columns, scale, width, height } = layoutTasks(
            tasks,
            w,
            h,
        );
        assert.equal(columns.length, 2);
        assert.equal(points.size, 161);
        assert.ok(scale > h / (160 * 22 + 68));
        const used = new Set();
        for (const [id, { x, y }] of points) {
            assert.ok(x > 0 && x < width && y > 22 && y < height);
            if (id !== "writer") assert.ok(x < points.get("writer").x);
            const key = x + "," + y;
            assert.ok(!used.has(key));
            used.add(key);
        }
    }
});
