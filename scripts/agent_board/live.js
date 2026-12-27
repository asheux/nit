"use strict";
function startBoard() {
    let current,
        previous,
        simulation,
        chooseFirst = true,
        active = "",
        detail = "messages",
        runs = [];
    const selector = $("source"),
        graph = $("dag");
    const alive = (m) => m?.terminal?.workers || [];
    const colors = {
        Running: "#55e2da",
        Done: "#70dca9",
        Failed: "#ff977b",
        Skipped: "#d2a778",
    };
    const short = (id) =>
        id
            .replace(/#swarm-mis-\d+-clone-/, " · ")
            .replace(/^claude-/, "Claude ")
            .replace(/^gpt-/, "GPT-");
    const isFinal = (m) =>
        /^(DONE|ERROR|FAILED|BLOCKED|ABORTED|CANCELLED|PARTIAL)/i.test(
            m.status,
        );
    function openTask(id) {
        active = id;
        if (id) detail = "tasks";
        $("look").value = $("phase").value = "";
        render();
        $("stream").scrollTop = 0;
    }
    const focus = (id) => openTask(active === id ? "" : id);
    const tasks = () => current.tasks;
    function display(t) {
        const live = alive(current).find((w) => w.id === t.id);
        if (live) return live.waiting ? "Approval" : "Running";
        return t.state;
    }
    function activity() {
        const ts = tasks(),
            term = current.terminal;
        const assigned = new Set(ts.map((t) => t.agent_id)).size;
        const done = ts.filter((t) => t.state === "Done").length;
        const working = ts.filter(
            (t) => display(t) === "Running" || display(t) === "Approval",
        );
        const count = term?.active ?? working.length;
        const queued = ts.filter((t) => display(t) === "Queued").length;
        const phase = term?.approval
            ? "Waiting for approval"
            : count
              ? term?.action || "Working now"
              : queued
                ? "Dispatched"
                : current.status === "PLAN"
                  ? "Planning"
                  : current.status;
        const agentCount = current.roster_count
            ? current.roster_count + " agents"
            : assigned + " assigned";
        $("progress").textContent =
            agentCount +
            " · " +
            (ts.length
                ? done + "/" + ts.length + " tasks done"
                : current.status);
        $("now").hidden = isFinal(current);
        $("now").className = term?.approval
            ? "approval"
            : count
              ? "online"
              : "";
        $("fraction").max = ts.length || 1;
        $("fraction").value = done;
        $("state").textContent =
            phase + (count > 1 ? " · " + count + " active" : "");
        const first = alive(current)[0];
        const metrics = [];
        if (first?.elapsed && count === 1)
            metrics.push(first.elapsed + " elapsed");
        if (Number.isInteger(term?.edits))
            metrics.push(
                term.edits +
                    " file" +
                    (term.edits === 1 ? "" : "s") +
                    " edited",
            );
        if (first?.output_age && first.output_age !== "--" && count === 1)
            metrics.push("Output " + first.output_age + " ago");
        if (term?.heartbeat) metrics.push("Heartbeat " + term.heartbeat);
        $("timing").textContent = metrics.join("   ·   ");
        const visible = working.length
            ? working
            : ts.filter((t) => t.state === "Queued");
        const lines = visible.slice(0, 3).map((t) => {
            const link = action(
                t.id + " · " + short(t.agent_id),
                () => focus(t.id),
                "runningTask",
            );
            link.title = t.title;
            link.setAttribute("aria-label", link.textContent + " · " + t.title);
            return link;
        });
        if (visible.length > 3)
            lines.push(
                action("Show " + (visible.length - 3) + " more", () => {
                    detail = "tasks";
                    active = "";
                    $("look").value = "";
                    $("phase").value = "";
                    render();
                }),
            );
        if (!lines.length)
            lines.push(
                el(
                    "span",
                    current.status === "PLAN"
                        ? "Preparing the task graph"
                        : term?.approval
                          ? "Review the pending request in nit."
                          : "Waiting for the next task update",
                ),
            );
        if (
            $("working").textContent !==
            lines.map((l) => l.textContent).join("")
        )
            $("working").replaceChildren(...lines);
    }
    const modes = new Map([
        ["full", "Full"],
        ["summary", "Summary"],
        ["truncated", "Truncated"],
        ["findings", "Review findings"],
        ["summarized-via-judge", "Via judge"],
        ["omitted", "Omitted"],
        ["duplicate", "Duplicate"],
    ]);
    const bytes = (n) => n.toLocaleString() + " B";
    let links = [],
        recorded = false;
    // Keep the planned DAG for layout. A repair can carry findings back from
    // a downstream reviewer without making that reviewer a prerequisite.
    function linksTo(task) {
        const sources = new Map(task.deps.map((id) => [id, []]));
        for (const h of task.handoffs || []) {
            if (!sources.has(h.from_task)) sources.set(h.from_task, []);
            sources.get(h.from_task).push(h);
        }
        return Array.from(sources, ([from, history]) => ({
            from,
            to: task.id,
            history,
            known: Array.isArray(task.handoffs),
            included: history.some((h) => h.bytes > 0),
        }));
    }
    function neighbors(id) {
        const related = new Set([id]);
        if (id)
            for (const l of links) {
                if (l.from === id) related.add(l.to);
                if (l.to === id) related.add(l.from);
            }
        return related;
    }
    function selection(h) {
        return h
            ? "Dispatch " +
                  h.dispatch +
                  " · " +
                  modes.get(h.mode) +
                  " · " +
                  bytes(h.bytes)
            : "Planned dependency";
    }
    function position(tasks, w, h) {
        const depths = new Map(),
            seen = new Set(),
            byId = new Map(tasks.map((t) => [t.id, t]));
        function depth(t) {
            if (!t || seen.has(t.id)) return 0;
            if (depths.has(t.id)) return depths.get(t.id);
            seen.add(t.id);
            const level = t.deps.length
                ? 1 + Math.max(...t.deps.map((id) => depth(byId.get(id))))
                : 0;
            seen.delete(t.id);
            depths.set(t.id, level);
            return level;
        }
        const columns = [];
        for (const t of tasks) (columns[depth(t)] ??= []).push(t);
        const width = Math.max(670, w, columns.length * 158);
        const height = Math.max(
            320,
            h,
            Math.max(...columns.map((c) => c.length)) * 22 + 66,
        );
        const points = new Map();
        const step = (width - 236) / Math.max(1, columns.length - 1);
        columns.forEach((col, i) => {
            const gap = Math.min(75, (height - 68) / col.length);
            col.forEach((t, j) =>
                points.set(t.id, {
                    x: columns.length === 1 ? width / 2 : 118 + step * i,
                    y: height / 2 + 10 + (j - (col.length - 1) / 2) * gap,
                    align:
                        i === 0
                            ? "left"
                            : i === columns.length - 1
                              ? "right"
                              : "middle",
                    gap,
                }),
            );
        });
        return { points, width, height, columns, step };
    }
    let zoom = 1,
        dx = 0,
        dy = 0,
        drag,
        frame;
    function view() {
        if (!frame) return;
        const { width: w, height: h } = frame;
        graph.setAttribute(
            "viewBox",
            [
                (w - w / zoom) / 2 + dx,
                (h - h / zoom) / 2 + dy,
                w / zoom,
                h / zoom,
            ].join(" "),
        );
    }
    function reset() {
        zoom = 1;
        dx = dy = 0;
        view();
    }
    function magnify(factor) {
        zoom = Math.min(6, Math.max(1, zoom * factor));
        if (zoom === 1) reset();
        else view();
    }
    $("in").onclick = () => magnify(1.35);
    $("out").onclick = () => magnify(1 / 1.35);
    $("home").onclick = reset;
    graph.onwheel = (e) => {
        if (e.ctrlKey || e.metaKey) {
            e.preventDefault();
            magnify(e.deltaY > 0 ? 0.85 : 1.18);
        }
    };
    graph.onpointerdown = (e) => {
        if (zoom === 1 || e.target.closest("[role=button]")) return;
        graph.setPointerCapture(e.pointerId);
        drag = [e.clientX, e.clientY, dx, dy];
    };
    graph.onpointermove = (e) => {
        if (!drag) return;
        const k = graph.getScreenCTM().a;
        dx = drag[2] + (drag[0] - e.clientX) / k;
        dy = drag[3] + (drag[1] - e.clientY) / k;
        view();
    };
    graph.onlostpointercapture = () => (drag = null);
    function draw() {
        if (!current) return;
        const ts = tasks();
        graph.replaceChildren();
        $("notice").textContent = ts.length
            ? ""
            : current.status === "PLAN"
              ? "Planning the mission. Waiting for nit to publish task assignments."
              : "No task assignments recorded.";
        if (!ts.length) return;
        const { points, width, height, columns, step } = (frame = position(
            ts,
            graph.clientWidth,
            graph.clientHeight,
        ));
        view();
        const related = neighbors(active);
        const edges = svg("g", {}, graph);
        const marks = svg("g", {}, graph);
        columns.forEach((col, i) => {
            const p = points.get(col[0].id);
            const roles = [...new Set(col.map((t) => t.role || "task"))];
            const label =
                roles.length > 1
                    ? roles.every((r) => r === "test" || r === "review")
                        ? "Checks"
                        : "Stage " + (i + 1)
                    : roles[0];
            svg(
                "text",
                { x: p.x, y: 22, class: "small", "text-anchor": "middle" },
                marks,
                label.toUpperCase() + " · " + col.length,
            );
        });
        const running = new Set(
            ts.filter((t) => display(t) === "Running").map((t) => t.id),
        );
        for (const { from, to, history, included } of links) {
            const a = points.get(from),
                b = points.get(to);
            if (!a || !b) continue;
            const hot = active === from || active === to;
            const color = hot
                ? included || !recorded
                    ? "#66ebe0"
                    : "#a6b7ca"
                : running.has(to)
                  ? "#54b7b9"
                  : "#46627a";
            const skip = b.x - a.x > step * 1.4,
                back = b.x <= a.x;
            const dir = back ? -1 : 1;
            const mx = a.x === b.x ? a.x + 75 : (a.x + b.x) / 2;
            const bend = back
                ? Math.min(height - 10, Math.max(a.y, b.y) + 72)
                : a.y < height / 2
                  ? 18
                  : height - 12;
            const curve =
                skip || b.x < a.x ? [mx, bend, mx, bend] : [mx, a.y, mx, b.y];
            const route =
                "M" +
                a.x +
                " " +
                a.y +
                "C" +
                [...curve, b.x - dir * 10, b.y].join(" ");
            const line = svg(
                "path",
                {
                    d: route,
                    fill: "none",
                    stroke: color,
                    "stroke-width": hot ? 2 : 1.2,
                    "stroke-dasharray": recorded && !included ? "4 4" : "none",
                    opacity: hot ? 0.95 : active ? 0.1 : skip ? 0.21 : 0.58,
                },
                edges,
            );
            svg(
                "title",
                {},
                line,
                from +
                    " → " +
                    to +
                    "\n" +
                    (history.length
                        ? history.map(selection).join("\n")
                        : selection()),
            );
            svg(
                "path",
                {
                    d:
                        "M" +
                        (b.x - dir * 14) +
                        " " +
                        (b.y - 3) +
                        "l" +
                        dir * 5 +
                        " 3 " +
                        -dir * 5 +
                        " 3",
                    fill: "none",
                    stroke: color,
                    opacity: active && !hot ? 0.15 : 1,
                },
                edges,
            );
        }
        for (const t of ts) {
            const b = points.get(t.id);
            const group = svg(
                "g",
                {
                    role: "button",
                    tabindex: 0,
                    transform: "translate(" + b.x + " " + b.y + ")",
                    opacity: !active || related.has(t.id) ? 1 : 0.21,
                    "aria-label": [t.id, t.title, display(t)].join(" "),
                },
                marks,
            );
            svg(
                "title",
                {},
                group,
                [t.title, short(t.agent_id), display(t)].join(" · "),
            );
            const color =
                display(t) === "Approval"
                    ? "#ffc16f"
                    : colors[display(t)] || "#8192a7";
            if (["Running", "Approval"].includes(display(t)) || t.id === active)
                svg(
                    "circle",
                    {
                        class: display(t) === "Running" ? "pulse" : "",
                        r: 10,
                        fill: color,
                        "fill-opacity": 0.14,
                        stroke: color,
                        "stroke-opacity": 0.42,
                    },
                    group,
                );
            svg(
                "circle",
                { r: 5.6, fill: color, stroke: "#09121d", "stroke-width": 2 },
                group,
            );
            const side = b.align === "left" ? -1 : 1;
            const anchor = side === -1 ? "end" : "start";
            const id = t.id.length > 12 ? "…" + t.id.slice(-11) : t.id;
            const name = t.agent_id.match(/clone-(\d+)$/)?.[1];
            const tag =
                (/^claude/i.test(t.agent_id)
                    ? "Claude"
                    : /^gpt/i.test(t.agent_id)
                      ? "GPT"
                      : t.agent_id.split("#")[0].slice(0, 7)) +
                (name ? " " + name : "");
            const compact =
                b.align !== "middle" ||
                b.gap < 49 ||
                columns.some((c) => c.length > 6 && c.includes(t));
            const label = compact
                ? id.length < 6
                    ? id + "   " + tag
                    : id
                : id + " · " + short(t.agent_id);
            const available = b.align === "middle" ? step - 25 : 98;
            const limit = Math.floor(available / 7);
            const clipped =
                label.length <= limit ? label : label.slice(0, limit - 1) + "…";
            if (compact) {
                svg(
                    "rect",
                    {
                        x: side === 1 ? -8 : -104,
                        y: -10,
                        height: 20,
                        width: 115,
                        fill: "transparent",
                    },
                    group,
                );
                svg(
                    "text",
                    { x: 14 * side, y: 4, "text-anchor": anchor },
                    group,
                    clipped,
                );
            } else {
                svg(
                    "rect",
                    {
                        x: -64,
                        y: -14,
                        height: 47,
                        width: 128,
                        fill: "transparent",
                    },
                    group,
                );
                svg(
                    "text",
                    { x: 0, y: 27, "text-anchor": "middle" },
                    group,
                    clipped,
                );
            }
            group.onclick = () => focus(t.id);
            group.onkeydown = (e) => {
                if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    focus(t.id);
                }
            };
        }
    }
    function handoffDetails(row, task) {
        const adjacent = links.filter(
            (l) => l.from === task.id || l.to === task.id,
        );
        if (!adjacent.length) return;
        const section = el("section", null, "handoffs");
        const heading = el("h3", "Prompt handoffs");
        const history = adjacent.flatMap((l) => l.history);
        const total = history.reduce((sum, h) => sum + h.bytes, 0);
        if (history.length) heading.append(el("span", bytes(total)));
        section.append(heading);
        for (const incoming of [true, false]) {
            for (const l of adjacent) {
                if ((l.to === task.id) !== incoming) continue;
                const other = incoming ? l.from : l.to,
                    peer = tasks().find((t) => t.id === other);
                const line = el("div", null, "handoff");
                const link = peer
                    ? action(other, () => openTask(other))
                    : el("span", other);
                if (peer)
                    link.title = peer.title + " · " + short(peer.agent_id);
                line.append(el("span", incoming ? "From" : "To"), link);
                const attempts = el("div");
                if (!l.history.length)
                    attempts.append(
                        el("span", l.known ? "Planned" : "Dependency"),
                    );
                for (const h of l.history) {
                    const entry = el("span", null, h.bytes ? "included" : "");
                    entry.title = selection(h);
                    const dispatch = el("small", "#" + h.dispatch);
                    dispatch.setAttribute(
                        "aria-label",
                        "Dispatch " + h.dispatch,
                    );
                    entry.append(
                        dispatch,
                        el("span", modes.get(h.mode)),
                        el("span", bytes(h.bytes)),
                    );
                    attempts.append(entry);
                }
                line.append(attempts);
                section.append(line);
            }
        }
        section.append(
            el(
                "small",
                "Bytes selected by nit for each dispatch. A dashed line means no direct bytes were recorded.",
            ),
        );
        row.append(section);
    }
    function renderList() {
        if (!current) return;
        const stream = $("stream");
        const q = $("look").value.toLowerCase().trim().replace(/^@/, "");
        const focused = neighbors(active);
        const rows = [];
        if (detail === "messages") {
            if (!current.messages) {
                stream.replaceChildren(
                    el(
                        "p",
                        "Saved messages are disabled for this board.",
                        "empty",
                    ),
                );
                return;
            }
            const posts = current.messages;
            for (const m of [...posts].reverse()) {
                if (active && !focused.has(m.task_id)) continue;
                if (
                    q &&
                    ![
                        m.text,
                        m.agent_id,
                        m.task_id || "",
                        m.channel,
                        short(m.agent_id),
                    ]
                        .join(" ")
                        .toLowerCase()
                        .includes(q)
                )
                    continue;
                const row = el("article");
                const header = el("div", null, "line");
                const model = el(
                    "strong",
                    m.channel === "Broadcast"
                        ? "nit · broadcast"
                        : short(m.agent_id),
                    m.channel === "Broadcast"
                        ? ""
                        : m.agent_id.startsWith("claude")
                          ? "claude"
                          : "codex",
                );
                model.title = m.agent_id;
                const tick = el("span", m.at);
                tick.title = "nit mission clock";
                header.append(model, tick);
                const text = m.text
                    .replace(/^#{1,6} +/gm, "")
                    .replaceAll("**", "")
                    .replaceAll(String.fromCharCode(96), "");
                const clipped =
                    text.length >= 580
                        ? text.slice(
                              0,
                              Math.max(465, text.lastIndexOf(".", 575) + 1),
                          ) + "…"
                        : text;
                row.append(header, el("p", clipped));
                row.title = "Excerpt from the saved mission thread";
                const t = tasks().find((t) => t.id === m.task_id);
                if (t) {
                    const trace = action(
                        t.id + " · " + t.title + " ↗",
                        () => openTask(t.id),
                        "trace",
                    );
                    trace.title = recorded
                        ? "View task and prompt handoffs"
                        : "View task and dependencies";
                    row.append(trace);
                }
                rows.push(row);
            }
            stream.replaceChildren(
                ...(rows.length
                    ? rows
                    : [
                          el(
                              "p",
                              active
                                  ? "No saved messages for this selection."
                                  : q
                                    ? "No matching messages."
                                    : "Waiting for a saved agent reply or a nit broadcast.",
                              "empty",
                          ),
                      ]),
            );
            return;
        }
        const priority = (t) =>
            ["Running", "Approval"].includes(display(t))
                ? 0
                : display(t) === "Queued"
                  ? 1
                  : 2;
        for (const t of [...tasks()].sort(
            (a, b) => priority(a) - priority(b),
        )) {
            if (active && !focused.has(t.id)) continue;
            if ($("phase").value && $("phase").value !== display(t)) continue;
            if (
                q &&
                ![
                    t.title,
                    t.id,
                    t.agent_id,
                    t.excerpt,
                    t.role,
                    short(t.agent_id),
                ]
                    .join(" ")
                    .toLowerCase()
                    .includes(q)
            )
                continue;
            const row = el("article", null, t.id === active ? "selected" : "");
            const info = el("div", null, "line");
            info.append(
                el("em", t.id),
                el("span", t.role),
                el("span", t.writes ? "· writer" : ""),
                el("span", display(t), display(t).toLowerCase()),
            );
            row.append(
                info,
                action(t.title, () => focus(t.id), "task"),
            );
            const agent = el("div", null, "line");
            const model = el(
                "span",
                short(t.agent_id),
                t.agent_id.startsWith("claude") ? "claude" : "codex",
            );
            model.title = t.agent_id;
            agent.append(
                model,
                el("span", t.output_present ? "Output saved" : ""),
            );
            row.append(agent);
            if (t.id === active) {
                if (recorded) handoffDetails(row, t);
                if (t.excerpt) row.append(el("p", t.excerpt, "excerpt"));
                if (!recorded && t.deps.length) {
                    const deps = el("div", null, "line");
                    deps.append(el("span", "Depends on"));
                    for (const d of t.deps)
                        deps.append(action(d, () => focus(d)));
                    row.append(deps);
                }
            }
            if (active === t.id) rows.unshift(row);
            else rows.push(row);
        }
        stream.replaceChildren(
            ...(rows.length
                ? rows
                : [
                      el(
                          "p",
                          !tasks().length
                              ? "No tasks published yet."
                              : "No matching tasks.",
                          "empty",
                      ),
                  ]),
        );
    }
    function verify() {
        const pane = $("stream"),
            m = current,
            proof = m.proof;
        const box = el("div", null, "reportRow");
        const pending = isFinal(m)
            ? "Required · no verdict recorded"
            : "Required · awaiting the checker";
        const verdict = m.proof_verdict || proof?.verdict;
        box.append(
            el("h3", "Formal verification"),
            el(
                "p",
                verdict
                    ? "Reported verdict · " + verdict
                    : m.proof_required
                      ? pending
                      : "No recorded proof",
            ),
        );
        if (proof) {
            const bound =
                proof.unwind == null ? "" : " · Unwind " + proof.unwind;
            box.append(
                el(
                    "p",
                    proof.checker +
                        bound +
                        " · " +
                        proof.check_count +
                        (proof.check_count === 1 ? " check" : " checks"),
                ),
            );
            for (const check of proof.checks)
                box.append(el("pre", check.property + "   " + check.status));
        }
        const command = el("div", null, "reportRow");
        const result = m.gates;
        command.append(
            el("h3", "Command gates"),
            el(
                "p",
                result
                    ? "Reported result · " +
                          (result.overall_ok ? "Passed" : "Failed")
                    : "No result recorded",
            ),
        );
        command.append(
            el("span", "Configuration · " + m.gate_selection, "line"),
        );
        for (const gate of result?.gates || []) {
            const line = el("div", null, "metric");
            line.append(
                el("span", gate.name),
                el(
                    "strong",
                    gate.ok ? "Passed" : "Failed",
                    gate.ok ? "done" : "failed",
                ),
            );
            command.append(line);
        }
        pane.replaceChildren(box, command);
    }
    function missionReport() {
        if (!current) return;
        const stats = {
            mission: current.label,
            template: current.template,
            status: current.status,
            assigned_agents: new Set(tasks().map((t) => t.agent_id)).size,
            tasks: tasks().length,
            dependencies: tasks().reduce((s, t) => s + t.deps.length, 0),
            outputs: tasks().filter((t) => t.output_present).length,
        };
        if (recorded) {
            const history = links.flatMap((l) => l.history);
            stats.handoff_records = history.length;
            stats.direct_payloads = history.filter((h) => h.bytes > 0).length;
            stats.bytes_selected = history
                .reduce((sum, h) => sum + h.bytes, 0)
                .toLocaleString();
            for (const [mode, name] of modes) {
                const count = history.filter((h) => h.mode === mode).length;
                if (count) stats[name] = count;
            }
        }
        const caption = recorded
            ? "Handoffs measure the output nit selected for local prompts, including repeat dispatches. Provider receipt and reading are unknown."
            : "This run records dependencies only. Prompt handoff data is unavailable.";
        report("Mission report", caption, {
            ...stats,
            proof_required: current.proof_required,
            proof: current.proof_verdict,
            reported_gates: current.gates
                ? current.gates.overall_ok
                    ? "Passed"
                    : "Failed"
                : null,
            report: current.report_status,
        });
    }
    function render() {
        if (!current) return;
        const ts = tasks();
        recorded = ts.some((t) => Array.isArray(t.handoffs));
        links = ts.flatMap(linksTo);
        $("planned").hidden = recorded;
        $("payloadKey").hidden = !recorded;
        if (active && !ts.some((t) => t.id === active)) active = "";
        $("total").textContent = ts.length;
        $("outputs").textContent = current.messages?.length || 0;
        activity();
        $("reset").hidden = !active;

        $("run").textContent =
            current.id +
            "   /   " +
            current.template +
            "   /   " +
            current.status;
        $("sim").textContent = isFinal(current)
            ? "Recorded run"
            : current.terminal
              ? "Live mission"
              : "Mission snapshot";
        $("sim").className = "observed";
        for (const id of ["tasks", "messages", "checks"])
            $(id).setAttribute("aria-pressed", id === detail);
        if (detail !== "messages") $("newPosts").hidden = true;
        $("find").hidden = detail === "checks";
        $("phase").hidden = detail === "messages";
        $("look").placeholder =
            detail === "messages"
                ? "Search saved messages or @agent"
                : "Search tasks, agents or roles";
        $("look").setAttribute("aria-label", $("look").placeholder);
        for (const state of new Set(ts.map(display)))
            if (!Array.from($("phase").options).some((o) => o.value === state))
                $("phase").add(new Option(state, state));
        draw();
        if (detail === "checks") verify();
        else renderList();
    }
    function select() {
        const label = selector.value;
        current = runs.find((m) => m.label === label);
        $("stats").disabled = !current;
        for (const id of ["live", "monitor"]) $(id).hidden = !label;
        for (const id of ["replay", "player"]) $(id).hidden = !!label;
        if (!label) {
            $("sim").className = "";
            $("sim").textContent = "Simulation";
            if (!simulation)
                simulation = fetch("/run.json")
                    .then((r) => r.json())
                    .then(mount)
                    .catch((err) => {
                        $("meta").textContent = err.message;
                    });
            else simulation.then((sim) => sim?.show());
            return;
        }
        simulation?.then((sim) => sim?.hide());
        if (!current) {
            $("now").hidden = true;
            $("sim").textContent = "Disconnected";
            $("sim").className = "offline";
            $("sync").textContent = "Waiting for nit";
            $("dag").replaceChildren();
            $("stream").replaceChildren();
            $("notice").textContent = "Mission snapshot unavailable.";
            $("progress").textContent = "";
            $("total").textContent = "";
            $("outputs").textContent = "";
            $("run").textContent = "";
            return;
        }
        touch();
        $("stats").onclick = missionReport;
        render();
    }
    selector.onchange = () => {
        chooseFirst = false;
        $("stream").scrollTop = 0;
        $("newPosts").hidden = true;
        detail = "messages";
        active = "";
        $("look").value = "";
        $("phase").replaceChildren(new Option("All states", ""));
        reset();
        select();
    };
    $("reset").onclick = () => focus("");
    for (const id of ["tasks", "messages", "checks"])
        $(id).onclick = () => {
            detail = id;
            render();
            $("stream").scrollTop = 0;
        };
    $("look").oninput = $("phase").onchange = renderList;
    new ResizeObserver(draw).observe(graph);
    let stream, watchdog, reconnect;
    function touch() {
        clearTimeout(watchdog);
        watchdog = setTimeout(lost, 11500);
        if (current && !isFinal(current)) {
            $("sync").textContent =
                (current.terminal ? "Terminal + snapshot" : "Snapshot") +
                " · " +
                new Date().toLocaleTimeString();
            $("sim").textContent = current.terminal
                ? "Live mission"
                : "Mission snapshot";
            $("sim").className = "observed";
        } else if (current) {
            $("sync").textContent = "Saved mission";
        }
    }
    function lost() {
        stream?.close();
        clearTimeout(watchdog);
        clearTimeout(reconnect);
        if (selector.value) {
            current = null;
            previous = null;
            selectOffline();
        }
        reconnect = setTimeout(connect, 1200);
    }
    function selectOffline() {
        $("stats").disabled = true;
        $("now").hidden = true;
        $("sim").textContent = "Reconnecting";
        $("sim").className = "offline";
        $("sync").textContent = "Disconnected · last known state";
        $("live").classList.add("staleView");
        $("progress").textContent = "Last known state";
    }
    function load(missions) {
        const first = previous === undefined;
        const key = JSON.stringify(missions, (k, v) =>
            ["heartbeat", "elapsed", "output_age"].includes(k) ? undefined : v,
        );
        runs = missions;
        for (const m of runs)
            if (!Array.from(selector.options).some((o) => o.value === m.label))
                selector.add(
                    new Option(m.label, m.label),
                    selector.options.length - 1,
                );
        if (chooseFirst && runs.length) {
            selector.value = runs[0].label;
            chooseFirst = false;
        }
        $("live").classList.remove("staleView");
        if (key !== previous && (first || selector.value)) {
            const oldSize = current?.messages?.length || 0;
            const pane = $("stream"),
                top = pane.scrollTop,
                height = pane.scrollHeight;
            select();
            if (
                detail === "messages" &&
                top > 15 &&
                current?.messages?.length > oldSize
            ) {
                pane.scrollTop = top + pane.scrollHeight - height;
                $("newPosts").hidden = false;
            }
        }
        previous = key;
        touch();
    }
    function connect() {
        stream = new EventSource("/events");
        stream.onerror = lost;
        stream.onmessage = (e) => load(JSON.parse(e.data).missions);
        stream.addEventListener("pulse", touch);
        stream.addEventListener("terminal", (e) => {
            const { label, terminal } = JSON.parse(e.data);
            const mission = runs.find((r) => r.label === label);
            if (!mission) return;
            const key = (t) =>
                JSON.stringify([
                    t?.approval,
                    t?.workers.map((w) => [w.id, w.waiting]),
                ]);
            const changed = key(mission.terminal) !== key(terminal);
            mission.terminal = terminal;
            if (current?.label === label) {
                current = mission;
                if (changed) render();
                else activity();
            }
            touch();
        });
    }
    $("newPosts").onclick = () => {
        $("newPosts").hidden = true;
        $("stream").scrollTop = 0;
    };
    $("stream").onscroll = () => {
        if ($("stream").scrollTop < 10) $("newPosts").hidden = true;
    };
    connect();
}
