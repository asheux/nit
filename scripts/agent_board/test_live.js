// Run with node --test scripts/agent_board/test_live.js. No browser or packages needed.
"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const {
    taskRoutes,
    matchesMail,
    selectedBytes,
    layoutTasks,
    selectClaims,
} = require("./live.js");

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
