"use strict";

// A receipt records what went into one prompt. Neither the selected output
// nor an addressed note implies that the recipient read it.
const selectedBytes = (h) =>
    h.bytes + (h.mail || []).reduce((sum, m) => sum + m.bytes, 0);

function taskRoutes(tasks) {
    const byId = new Map(tasks.map((t) => [t.id, t]));
    const links = [],
        mail = [];
    for (const task of tasks) {
        // A repair may include findings from a reviewer downstream of it.
        // These routes belong in the history, never in the planned DAG.
        const sources = new Map(task.deps.map((id) => [id, []]));
        for (const h of task.handoffs || []) {
            if (!sources.has(h.from_task)) sources.set(h.from_task, []);
            sources.get(h.from_task).push(h);
            for (const message of h.mail || [])
                mail.push({
                    from: byId.get(h.from_task),
                    to: task,
                    dispatch: h.dispatch,
                    ...message,
                });
        }
        for (const [from, history] of sources)
            links.push({
                from,
                to: task.id,
                history,
                known: Array.isArray(task.handoffs),
                included: history.some((h) => selectedBytes(h) > 0),
            });
    }
    return { byId, links, mail };
}

function matchesMail(m, filter, focus) {
    if (focus && m.from.id !== focus && m.to.id !== focus) return false;
    if (filter === "included") return m.bytes > 0;
    if (filter === "aggregated") return !!m.aggregated;
    if (filter === "omitted") return m.bytes === 0 && !m.aggregated;
    return !filter || filter === "mail" || filter === m.kind;
}

// Callsigns belong to the current task owner. A previous assignee may
// still appear in history, so never apply a new owner's name to that ID.
const short = (id, task) => {
    const name = task?.agent_id === id && task.callsign;
    const model = (name ? id.split("#")[0] : id)
        .replace(/#swarm-mis-\d+-clone-/, " · ")
        .replace(/^claude-/, "Claude ")
        .replace(/^gpt-/, "GPT-");
    return name ? name + " · " + model : model;
};

const moved = (d) => d.from_agent !== d.to_agent;
const reassigned = (task) => task.schedule?.some(moved) ?? false;
const selfChecked = (task) =>
    task.schedule?.some((d) => d.reason === "Self-check") ?? false;
const assignment = (d, task) =>
    (moved(d) ? short(d.from_agent, task) + " → " : "") +
    short(d.to_agent, task);

const working = (state) => state === "Approval" || state === "Running";
const taskPriority = new Map([
    ["Approval", 1],
    ["Failed", 2],
    ["Running", 3],
    ["Queued", 4],
]);

function matchesTask(t, state, filter, query) {
    if (filter === "working") {
        if (!working(state)) return false;
    } else if (filter === "reassigned") {
        if (!reassigned(t)) return false;
    } else if (filter === "self-checked") {
        if (!selfChecked(t)) return false;
    } else if (filter && filter !== state) return false;
    if (!query) return true;
    const matches = (...fields) =>
        fields.join(" ").toLowerCase().includes(query);
    return (
        matches(
            t.title,
            t.id,
            t.agent_id,
            t.excerpt,
            t.role,
            short(t.agent_id, t),
        ) ||
        (t.schedule || []).some((d) =>
            matches(d.from_agent, d.to_agent, d.reason, assignment(d, t)),
        )
    );
}

function taskPage(tasks, display, active, focused, filter, query, limit) {
    // Pin the selected task and surface approvals/failures first. Search the
    // entire run before paging so the last worker stays directly accessible.
    const groups = Array.from({ length: 6 }, () => []);
    let count = 0;
    for (const task of tasks) {
        if (active && !focused.has(task.id)) continue;
        const state = display(task);
        if (!matchesTask(task, state, filter, query)) continue;
        const rank = active === task.id ? 0 : (taskPriority.get(state) ?? 5);
        if (groups[rank].length < limit) groups[rank].push(task);
        count++;
    }
    return { items: groups.flat().slice(0, limit), count };
}

const claimActions = {
    contested: "Compare the conflicting results on the same revision.",
    refuted: "Reproduce the reported failure.",
    unresolved: "Run a fresh check on the current revision.",
    supported: "",
};

function selectClaims(evidence, filter, focus, query) {
    const urgency = Object.keys(claimActions);
    return evidence
        .filter((c) => {
            if (focus && !c.sources.includes(focus)) return false;
            if (filter && (filter === "stale" ? !c.stale : c.state !== filter))
                return false;
            return (
                !query ||
                [
                    c.claim,
                    c.file,
                    c.state,
                    c.failure_case,
                    ...c.sources,
                    ...(c.methods || []),
                ]
                    .join(" ")
                    .toLowerCase()
                    .includes(query)
            );
        })
        .sort((a, b) => urgency.indexOf(a.state) - urgency.indexOf(b.state));
}

const ownerCount = (tasks) => new Set(tasks.map((t) => t.agent_id)).size;

function teamLabel({ tasks, roster_count, spare_workers }) {
    const assigned = ownerCount(tasks) + " assigned";
    if (Number.isInteger(spare_workers))
        return "1 planner · " + assigned + " · " + spare_workers + " spare";
    return roster_count ? roster_count + " agents" : assigned;
}

function stageLabel(column, index, hasDrafts) {
    const roles = [...new Set(column.map((t) => t.role || "task"))];
    if (roles.length === 1) {
        if (
            hasDrafts &&
            roles[0] === "integrate" &&
            column.every((t) => t.writes)
        )
            return "Write";
        return roles[0];
    }
    if (roles.every((r) => ["test", "check", "review", "verify"].includes(r)))
        return "Checks";
    const label = roles.join(" + ");
    return label.length <= 15 ? label : "Stage " + (index + 1);
}

function layoutTasks(tasks, w, h) {
    // Mission order need not be topological. Walk a queue of ready tasks
    // so a deep chain never consumes the browser's call stack.
    const graph = new Map(),
        ready = [];
    for (const task of tasks) {
        const node = { pending: task.deps.length, depth: 0, next: [] };
        graph.set(task.id, node);
        if (!node.pending) ready.push(node);
    }
    for (const task of tasks) {
        const node = graph.get(task.id);
        for (const id of task.deps) graph.get(id)?.next.push(node);
    }
    for (let i = 0; i < ready.length; i++) {
        const node = ready[i];
        for (const next of node.next) {
            next.depth = Math.max(next.depth, node.depth + 1);
            if (!--next.pending) ready.push(next);
        }
    }
    // Keep the original within-stage order stable as workers finish.
    const stages = [];
    for (const t of tasks) (stages[graph.get(t.id).depth] ??= []).push(t);
    // A wide fan-out (e.g. 160 proposals) in a single column shrinks
    // every label to a few pixels. Wrap the stage into balanced lanes
    // when that gives the whole graph a larger scale on this screen.
    const columns = stages.filter(Boolean);
    const tallest = columns.reduce((n, col) => Math.max(n, col.length), 1);
    let low = 1,
        high = tallest,
        rows,
        lanes,
        width,
        height,
        scale = 0;
    // More rows always make the graph narrower or leave its width alone.
    // Search for the crossover instead of measuring every possible height.
    while (low <= high) {
        const n = Math.floor((low + high) / 2);
        const count = columns.reduce((s, c) => s + Math.ceil(c.length / n), 0);
        const W = Math.max(670, w, count * 148 + 90);
        const H = Math.max(320, h, n * 22 + 68);
        const fitX = (w || 670) / W,
            fitY = (h || 320) / H;
        const fit = Math.min(fitX, fitY);
        if (fit > scale || (fit === scale && n > rows)) {
            scale = fit;
            rows = n;
            lanes = count;
            width = W;
            height = H;
        }
        if (fitX <= fitY) low = n + 1;
        else high = n - 1;
    }
    const points = new Map();
    const step = (width - 236) / Math.max(1, lanes - 1);
    const centers = [];
    let lane = 0;
    columns.forEach((col, i) => {
        const count = Math.ceil(col.length / rows);
        const length = Math.ceil(col.length / count);
        const gap = Math.min(75, (height - 68) / length);
        const x = lanes === 1 ? width / 2 : 118 + step * lane;
        centers.push(x + (step * (count - 1)) / 2);
        col.forEach((t, j) => {
            const index = Math.floor(j / length);
            const align =
                i === 0
                    ? "left"
                    : i === columns.length - 1
                      ? "right"
                      : "middle";
            points.set(t.id, {
                x: x + step * index,
                y: height / 2 + 11 + ((j % length) - (length - 1) / 2) * gap,
                align,
                compact: align !== "middle" || gap < 49 || col.length > 6,
            });
        });
        lane += count;
    });
    return { points, width, height, columns, centers, step, scale };
}

if (typeof module !== "undefined")
    module.exports = {
        taskRoutes,
        taskPage,
        matchesMail,
        matchesTask,
        selfChecked,
        assignment,
        selectedBytes,
        stageLabel,
        teamLabel,
        layoutTasks,
        selectClaims,
    };

function startBoard() {
    const taskBatch = 128;
    let current,
        previous,
        simulation,
        chooseFirst = true,
        active = "",
        taskLimit = taskBatch,
        handoffLimit = taskBatch,
        detail = "messages",
        runs = [];
    const selector = $("source"),
        graph = $("dag");
    let workers = new Map();
    const colors = {
        Running: "#55e2da",
        Done: "#70dca9",
        Failed: "#ff977b",
        Skipped: "#d2a778",
    };
    const isFinal = (m) =>
        /^(DONE|ERROR|FAILED|BLOCKED|ABORTED|CANCELLED|PARTIAL)/i.test(
            m.status,
        );
    function openTask(id, filter = "") {
        active = id;
        taskLimit = handoffLimit = taskBatch;
        if (id || filter) detail = "tasks";
        $("look").value = $("mailFilter").value = "";
        $("phase").value = filter;
        $("claimFilter").value = "";
        messageRows.clear();
        $("newPosts").hidden = true;
        render();
        $("stream").scrollTop = 0;
    }
    // Cached message cards only need an ID, not a full historical snapshot.
    const goToTask = (id) => () => openTask(id);
    const focus = (id) => openTask(active === id ? "" : id);
    const tasks = () => current.tasks;
    function display(t) {
        const live = workers.get(t.id);
        if (live) return live.waiting ? "Approval" : "Running";
        return t.state;
    }
    let activityKey;
    function activity() {
        const ts = tasks(),
            term = current.terminal;
        const done = ts.filter((t) => t.state === "Done").length;
        const failed = ts.filter((t) => t.state === "Failed").length;
        const skipped = ts.filter((t) => t.state === "Skipped").length;
        const finished = done + failed + skipped;
        const busy = ts.filter((t) => working(display(t)));
        // nit's top bar covers all active agents, even in other missions.
        // Attribute work to this run only from the matching task rows.
        const count = busy.length;
        const queued = ts.filter((t) => display(t) === "Queued").length;
        const phase = term?.approval
            ? "Waiting for approval"
            : count
              ? term?.action || "Working now"
              : queued
                ? "Queued"
                : current.status === "PLAN"
                  ? "Planning"
                  : current.status;
        $("progress").title = Number.isInteger(current.spare_workers)
            ? current.roster_count +
              " agents total. Spare workers have no tasks in this plan."
            : "";
        $("progress").textContent = [
            teamLabel(current),
            ts.length
                ? finished + "/" + ts.length + " finished"
                : current.status,
            failed && failed + " failed",
            skipped && skipped + " skipped",
        ]
            .filter(Boolean)
            .join(" · ");
        $("now").hidden = isFinal(current);
        $("now").className = term?.approval
            ? "approval"
            : count
              ? "online"
              : "";
        $("fraction").max = ts.length || 1;
        $("fraction").value = finished;
        $("state").textContent =
            phase + (count > 1 ? " · " + count + " active" : "");
        const first = term?.workers[0];
        const metrics = [];
        if (term && term.active !== count)
            metrics.push(term.active + " active in nit");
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
        const visible = busy.length
            ? busy
            : ts.filter((t) => t.state === "Queued");
        const firstTasks = term?.approval
            ? visible
                  .filter((t) => display(t) === "Approval")
                  .concat(visible.filter((t) => display(t) !== "Approval"))
            : visible;
        const firstThree = firstTasks.slice(0, 3);
        const filter = busy.length ? "working" : "Queued";
        const key = JSON.stringify([
            firstThree.map((t) => [t.id, t.agent_id, t.callsign, t.title]),
            filter,
            visible.length,
            current.status,
            term?.approval,
        ]);
        if (key === activityKey) return;
        activityKey = key;
        const lines = firstThree.map((task) => {
            const link = action(
                task.id + " · " + short(task.agent_id, task),
                () => focus(task.id),
                "runningTask",
            );
            link.title = task.title;
            link.setAttribute("aria-label", link.textContent + " · " + task.title);
            return link;
        });
        if (visible.length > 3)
            lines.push(
                action(
                    "Show " +
                        visible.length +
                        (busy.length ? " active" : " queued"),
                    () => openTask("", filter),
                ),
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
        mail = [],
        byId = new Map(),
        recorded = false;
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
                  bytes(h.bytes) +
                  (h.mail || []).map((m) => "\n" + mailSummary(m)).join("")
            : "Planned dependency";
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
        const max = frame ? Math.max(6, 1.4 / frame.scale) : 6;
        zoom = Math.min(max, Math.max(1, zoom * factor));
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
    let lastDrawing, lastEdges, edges, marks;
    const nodes = new Map();
    function draw() {
        if (!current) return;
        const ts = tasks();
        const dense = links.length > 1500;
        $("dense").hidden = !dense;
        if (dense)
            $("dense").textContent = active
                ? "Showing connections for " + active
                : "Select a task to explore " +
                  links.length.toLocaleString() +
                  " connections";
        $("notice").textContent = ts.length
            ? ""
            : current.status === "PLAN"
              ? "Planning the mission. Waiting for nit to publish task assignments."
              : "No task assignments recorded.";
        // Updating one worker should not rebuild thousands of SVG groups.
        // Keep geometry until the graph, its stage headings or its size change.
        const drawing = JSON.stringify([
            current.label,
            graph.clientWidth,
            graph.clientHeight,
            ts.map((t) => [t.id, t.deps, t.role, t.writes]),
        ]);
        const previousFocus = document.activeElement?.dataset?.task;
        if (drawing !== lastDrawing) {
            lastDrawing = drawing;
            lastEdges = undefined;
            nodes.clear();
            graph.replaceChildren();
            frame = layoutTasks(ts, graph.clientWidth, graph.clientHeight);
            view();
            edges = svg("g", {}, graph);
            marks = svg("g", {}, graph);
            const hasDrafts = ts.some((t) => t.role === "draft");
            frame.columns.forEach((col, i) => {
                const label = stageLabel(col, i, hasDrafts);
                svg(
                    "text",
                    {
                        x: frame.centers[i],
                        y: 22,
                        class: "small",
                        "text-anchor": "middle",
                    },
                    marks,
                    label.toUpperCase() + " · " + col.length,
                );
            });
        }
        // Omit hidden connections before comparing histories. Dense graphs
        // draw only the selected task's links, regardless of run size.
        const visible = dense
            ? links.filter((l) => active === l.from || active === l.to)
            : links;
        const running = new Set(
            ts.filter((t) => display(t) === "Running").map((t) => t.id),
        );
        const edgeKey = JSON.stringify([
            active,
            recorded,
            visible,
            dense ? null : [...running],
        ]);
        if (edgeKey !== lastEdges) {
            lastEdges = edgeKey;
            edges.replaceChildren();
            drawEdges(visible, running);
        }
        drawTasks(ts, previousFocus);
    }

    function drawEdges(visible, running) {
        const { points, height, step } = frame;
        for (const { from, to, history, included } of visible) {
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
    }

    function drawTasks(ts, previousFocus) {
        const { points, step } = frame;
        const related = neighbors(active);
        for (const t of ts) {
            const b = points.get(t.id);
            const decision = t.schedule?.at(-1);
            const opacity = !active || related.has(t.id) ? 1 : 0.21;
            const state = display(t);
            const key = JSON.stringify([
                t.title,
                t.agent_id,
                t.callsign,
                state,
                decision,
                opacity,
                t.id === active,
            ]);
            const previousNode = nodes.get(t.id);
            if (previousNode?.key === key) continue;
            const agent = decision
                ? assignment(decision, t) + " · " + decision.reason
                : short(t.agent_id, t);
            const group = svg(
                "g",
                {
                    role: "button",
                    "data-task": t.id,
                    tabindex: 0,
                    transform: "translate(" + b.x + " " + b.y + ")",
                    opacity,
                    "aria-label": [t.id, t.title, display(t), agent].join(" "),
                },
                marks,
            );
            previousNode?.group.replaceWith(group);
            nodes.set(t.id, { key, group });
            svg("title", {}, group, [t.title, agent, state].join(" · "));
            const color =
                state === "Approval" ? "#ffc16f" : colors[state] || "#8192a7";
            if (working(state) || t.id === active)
                svg(
                    "circle",
                    {
                        class: state === "Running" ? "pulse" : "",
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
            const compact = b.compact;
            const label = compact
                ? id.length < 6
                    ? id + "   " + (t.callsign || tag)
                    : id
                : id + " · " + short(t.agent_id, t);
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
            const taskId = t.id;
            group.onclick = () => focus(taskId);
            group.onkeydown = (e) => {
                if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    focus(taskId);
                }
            };
            if (taskId === previousFocus) group.focus({ preventScroll: true });
        }
    }
    const mailSummary = (m) =>
        m.kind[0].toUpperCase() +
        m.kind.slice(1) +
        (m.aggregated
            ? " · In summary"
            : m.bytes
              ? " · In prompt · " + bytes(m.bytes)
              : " · Omitted");

    function mailContent(parent, m) {
        const meta = el(
            "span",
            mailSummary(m),
            m.aggregated ? "running" : m.bytes ? "included" : "omitted",
        );
        meta.title = m.aggregated
            ? "Counted in a shared summary. Original text omitted."
            : m.bytes
              ? "Selected for the prompt. Reading is unknown."
              : "Omitted from this prompt.";
        parent.append(meta);
        if (m.text) parent.append(el("p", m.text, "mailText"));
    }

    function handoffDetails(row, task) {
        const adjacent = links.filter(
            (l) => l.from === task.id || l.to === task.id,
        );
        if (!adjacent.length) return;
        const section = el("section", null, "handoffs");
        const heading = el("h3", "Prompt handoffs");
        const history = adjacent.flatMap((l) => l.history);
        const total = history.reduce((sum, h) => sum + selectedBytes(h), 0);
        if (history.length) heading.append(el("span", bytes(total)));
        section.append(heading);
        const ordered = adjacent
            .filter((l) => l.to === task.id)
            .concat(adjacent.filter((l) => l.to !== task.id));
        for (const l of ordered.slice(0, handoffLimit)) {
            const incoming = l.to === task.id;
            const other = incoming ? l.from : l.to,
                peer = byId.get(other);
            const line = el("div", null, "handoff");
            const link = peer
                ? action(other, goToTask(other))
                : el("span", other);
            if (peer) link.title = peer.title + " · " + short(peer.agent_id, peer);
            line.append(el("span", incoming ? "From" : "To"), link);
            const attempts = el("div");
            if (!l.history.length)
                attempts.append(el("span", l.known ? "Planned" : "Dependency"));
            for (const h of l.history) {
                const entry = el("span", null, h.bytes ? "included" : "");
                entry.title = selection(h);
                const dispatch = el("small", "#" + h.dispatch);
                dispatch.setAttribute("aria-label", "Dispatch " + h.dispatch);
                entry.append(
                    dispatch,
                    el(
                        "span",
                        (h.mail?.length ? "Output · " : "") + modes.get(h.mode),
                    ),
                    el("span", bytes(h.bytes)),
                );
                attempts.append(entry);
                for (const m of h.mail || []) {
                    const note = el("div", null, "dispatchNote");
                    mailContent(note, m);
                    attempts.append(note);
                }
            }
            line.append(attempts);
            section.append(line);
        }
        if (ordered.length > handoffLimit)
            section.append(
                action(
                    "Show more connections",
                    () => {
                        handoffLimit += taskBatch;
                        renderList();
                    },
                    "showMore",
                ),
            );
        section.append(
            el(
                "small",
                "Output and mail selected for each prompt. A dashed line means no direct bytes were recorded. Reading is unknown.",
            ),
        );
        row.append(section);
    }
    function mailRow(m) {
        const row = el("article", null, "mail");
        const header = el("div", null, "line");
        for (const task of [m.from, m.to]) {
            const who = action(
                short(task.agent_id, task),
                goToTask(task.id),
                task.agent_id.startsWith("claude") ? "claude" : "codex",
            );
            who.title = task.id + " · " + task.title;
            if (task === m.to) header.append(el("span", "→"));
            header.append(who);
        }
        row.append(header);
        mailContent(row, m);
        row.append(
            action(
                m.from.id +
                    " → " +
                    m.to.id +
                    " · Dispatch " +
                    m.dispatch +
                    " ↗",
                goToTask(m.to.id),
                "trace",
            ),
        );
        return row;
    }

    function savedRow(m, task) {
        const row = el("article");
        const header = el("div", null, "line");
        const broadcast = m.channel === "Broadcast";
        const model = el(
            "strong",
            broadcast ? "nit · broadcast" : short(m.agent_id, task),
            broadcast
                ? ""
                : m.agent_id.startsWith("claude")
                  ? "claude"
                  : "codex",
        );
        model.title = m.agent_id;
        const tick = el("span", m.at);
        tick.title = "nit mission clock";
        header.append(model, tick);
        row.append(header, el("p", m.text));
        row.title = "Excerpt from the saved mission thread";
        if (task)
            row.append(
                action(
                    task.id + " · " + task.title + " ↗",
                    goToTask(task.id),
                    "trace",
                ),
            );
        return row;
    }

    // Reuse matching rows across updates. Search the complete snapshot and
    // add more cards as requested instead of mounting every message at once.
    const messagePage = 128;
    let messageRows = new Map(),
        messageLimit = messagePage,
        unread;
    function renderMessages(pane, q, focused) {
        const filter = $("mailFilter").value;
        const rows = new Map(),
            seen = new Map();
        const matches = (...fields) =>
            !q || fields.join(" ").toLowerCase().includes(q);
        const route = (task) => [
            task.id,
            task.agent_id,
            task.title,
            short(task.agent_id, task),
        ];
        const add = (fields, build) => {
            const key = JSON.stringify(fields);
            const n = seen.get(key) || 0;
            seen.set(key, n + 1);
            const id = n + key;
            rows.set(id, messageRows.get(id) || build());
        };
        let count = 0,
            shown = 0;
        for (const m of mail) {
            if (shown > messageLimit) break;
            if (!matchesMail(m, filter, active)) continue;
            const fields = [
                ...route(m.from),
                ...route(m.to),
                m.dispatch,
                m.kind,
                m.bytes,
                m.aggregated,
                m.text,
            ];
            if (!matches(...fields)) continue;
            if (++shown > messageLimit) break;
            if (!count++)
                add(["mail"], () => el("h3", "Task mail", "messageGroup"));
            add(fields, () => mailRow(m));
        }
        if (
            shown <= messageLimit &&
            (!filter || filter === "saved") &&
            current.messages
        ) {
            let saved = 0;
            for (const m of [...current.messages].reverse()) {
                if (active && !focused.has(m.task_id)) continue;
                const task = byId.get(m.task_id);
                const fields = [
                    m.at,
                    m.agent_id,
                    m.channel,
                    m.text,
                    m.task_id,
                    task?.title,
                    short(m.agent_id, task),
                ];
                if (!matches(...fields)) continue;
                if (++shown > messageLimit) break;
                if (!saved++ && count)
                    add(["saved"], () =>
                        el("h3", "Saved messages", "messageGroup"),
                    );
                add(fields, () => savedRow(m, task));
            }
        }
        if (shown > messageLimit)
            add(["more"], () =>
                action(
                    "Show more messages",
                    () => {
                        messageLimit += messagePage;
                        renderList();
                    },
                    "showMore",
                ),
            );
        if (!rows.size) {
            const empty =
                !current.messages && filter === "saved"
                    ? "Saved replies are disabled for this board."
                    : q || active || filter
                      ? "No matching messages."
                      : isFinal(current)
                        ? "No messages recorded."
                        : "Waiting for task mail" +
                          (current.messages ? " or a saved reply." : ".");
            add([empty], () => el("p", empty, "empty"));
        }
        const top = pane.scrollTop;
        const reading = top > 15 && messageRows.size;
        const anchor =
            reading &&
            Array.from(messageRows.values()).find(
                (row) =>
                    row.isConnected && row.offsetTop + row.offsetHeight > top,
            );
        const before = anchor && anchor.offsetTop;
        let added;
        for (const [id, row] of messageRows) if (!rows.has(id)) row.remove();
        if (!messageRows.size) pane.replaceChildren();
        let i = 0;
        for (const [id, row] of rows) {
            if (!messageRows.has(id) && row.tagName === "ARTICLE")
                added ??= row;
            if (pane.children[i] !== row)
                pane.insertBefore(row, pane.children[i] || null);
            i++;
        }
        if (anchor?.isConnected) {
            pane.scrollTop = top + anchor.offsetTop - before;
        } else if (!reading) pane.scrollTop = 0;
        if (
            messageRows.size &&
            added &&
            (added.offsetTop < pane.scrollTop ||
                added.offsetTop >= pane.scrollTop + pane.clientHeight)
        ) {
            unread = added;
            $("newPosts").hidden = false;
        } else if (!unread?.isConnected) $("newPosts").hidden = true;
        messageRows = rows;
    }

    let claimLimit = 64,
        previousClaims;
    function renderClaims(pane, query) {
        const evidence = current.evidence;
        const filter = $("claimFilter").value;
        const key = JSON.stringify([
            evidence,
            filter,
            active,
            query,
            claimLimit,
        ]);
        if (key === previousClaims) return;
        previousClaims = key;
        if (!evidence) {
            pane.replaceChildren(
                el(
                    "p",
                    "Claim details unavailable for this snapshot.",
                    "empty",
                ),
            );
            return;
        }
        const claims = selectClaims(evidence, filter, active, query);
        const intro = el(
            "p",
            "Agent reports only. Counts reflect distinct checks on the current revision. Forwarding a result adds no votes.",
            "intro",
        );
        const rows = [intro];
        if (!claims.length) rows.push(el("p", "No matching claims.", "empty"));
        for (const c of claims.slice(0, claimLimit)) {
            const row = el("article", null, "claim");
            const header = el("div", null, "line");
            const rating =
                c.state !== "supported"
                    ? c.state
                    : !c.corroborated
                      ? "Supported · tentative"
                      : "Supported · corroborated";
            header.append(
                el("strong", c.claim),
                el("span", rating, "tag " + c.state),
            );
            row.append(header);
            if (c.file || c.methods?.length)
                row.append(
                    el(
                        "div",
                        [c.file, c.methods?.join(", ")]
                            .filter(Boolean)
                            .join(" · "),
                        "line",
                    ),
                );
            row.append(
                el(
                    "p",
                    [
                        c.support + " passed",
                        c.against + " failed",
                        c.stale + " stale",
                        c.forwards + " forwarded",
                    ].join(" · "),
                ),
            );
            if (claimActions[c.state])
                row.append(
                    el(
                        "p",
                        claimActions[c.state] +
                            (c.failure_case
                                ? " Failing case · " + c.failure_case
                                : ""),
                        "nextCheck",
                    ),
                );
            const sources = el("div", null, "line");
            sources.append(el("em", "Sources"));
            // A claim can reference the entire roster. Create its task
            // buttons only when the operator opens that claim's sources.
            let shown = 0;
            function showSources() {
                const end = Math.min(shown + taskBatch, c.sources.length);
                for (; shown < end; shown++) {
                    const id = c.sources[shown];
                    sources.append(action(id, goToTask(id)));
                }
                if (shown < c.sources.length) {
                    const next = action(
                        "Show more sources",
                        () => {
                            next.remove();
                            showSources();
                        },
                        "showMore",
                    );
                    sources.append(next);
                }
            }
            if (c.sources.length > 6) {
                const more = el("details");
                more.ontoggle = () => {
                    if (more.open && !shown) showSources();
                };
                more.append(
                    el("summary", c.sources.length + " source tasks"),
                    sources,
                );
                row.append(more);
            } else {
                showSources();
                row.append(sources);
            }
            rows.push(row);
        }
        if (claims.length > claimLimit)
            rows.push(
                action(
                    "Show more claims",
                    () => {
                        claimLimit += 64;
                        renderList();
                    },
                    "showMore",
                ),
            );
        pane.replaceChildren(...rows);
    }

    function assignmentDetails(row, task) {
        if (!task.schedule?.length) return;
        const section = el("section", null, "handoffs assignments");
        section.append(el("h3", "Assignment history"));
        for (const d of task.schedule) {
            const line = el("div", null, "line");
            const route = el("em", assignment(d, task));
            route.title = moved(d)
                ? d.from_agent + " → " + d.to_agent
                : d.to_agent;
            const depth = el(
                "span",
                d.depth === 1 ? "End of chain" : d.depth + " tasks in chain",
            );
            depth.title =
                "Longest remaining chain of dependent tasks, including this one.";
            line.append(route);
            const reason = el("p", d.reason);
            reason.append(depth);
            section.append(line, reason);
        }
        row.append(section);
    }

    function renderList() {
        if (!current) return;
        const stream = $("stream");
        const q = $("look").value.toLowerCase().trim().replace(/^@/, "");
        const focused = neighbors(active);
        if (detail === "claims") return renderClaims(stream, q);
        if (detail === "messages") return renderMessages(stream, q, focused);
        const rows = [];
        const page = taskPage(
            tasks(),
            display,
            active,
            focused,
            $("phase").value,
            q,
            taskLimit,
        );
        for (const t of page.items) {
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
                short(t.agent_id, t),
                t.agent_id.startsWith("claude") ? "claude" : "codex",
            );
            model.title = t.agent_id;
            const transfer = t.schedule?.findLast(moved);
            if (transfer && t.id !== active) {
                const former = el("em", short(transfer.from_agent) + " →");
                former.title = "Reassigned from " + transfer.from_agent;
                agent.append(former);
            }
            agent.append(
                model,
                el("span", t.output_present ? "Output saved" : ""),
            );
            row.append(agent);
            if (selfChecked(t))
                row.append(
                    el(
                        "div",
                        "Self-check · This worker contributed to the input.",
                        "selfCheck",
                    ),
                );
            if (transfer && t.id !== active)
                row.append(
                    el("div", "Reassigned · " + transfer.reason, "transfer"),
                );
            if (t.id === active) {
                assignmentDetails(row, t);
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
            rows.push(row);
        }
        if (page.count > taskLimit)
            rows.push(
                action(
                    "Show more tasks · " + taskLimit + " of " + page.count,
                    () => {
                        taskLimit += taskBatch;
                        renderList();
                    },
                    "showMore",
                ),
            );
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
            assigned_agents: ownerCount(tasks()),
            tasks: tasks().length,
            dependencies: tasks().reduce((s, t) => s + t.deps.length, 0),
            outputs: tasks().filter((t) => t.output_present).length,
        };
        if (Number.isInteger(current.spare_workers)) {
            stats.team_size = current.roster_count;
            stats.spare_workers = current.spare_workers;
        }
        if (tasks().some((t) => t.schedule?.length))
            stats.tasks_reassigned = tasks().filter(reassigned).length;
        const selfChecks = tasks().filter(selfChecked).length;
        if (selfChecks) stats.tasks_with_self_checks = selfChecks;
        if (recorded) {
            const history = links.flatMap((l) => l.history);
            stats.handoff_records = history.length;
            stats.direct_payloads = history.filter(
                (h) => selectedBytes(h) > 0,
            ).length;
            stats.bytes_selected = history
                .reduce((sum, h) => sum + selectedBytes(h), 0)
                .toLocaleString();
            if (mail.length) {
                stats.mail_in_prompts = mail.filter((m) => m.bytes > 0).length;
                const summaries = mail.filter((m) => m.aggregated).length;
                if (summaries) stats.mail_in_summaries = summaries;
                stats.mail_omitted =
                    mail.length - stats.mail_in_prompts - summaries;
            }
            for (const [mode, name] of modes) {
                const count = history.filter((h) => h.mode === mode).length;
                if (count) stats["Output · " + name] = count;
            }
        }
        if (current.evidence?.length) {
            stats.agent_claims = current.evidence.length;
            stats.contested_claims = current.evidence.filter(
                (c) => c.state === "contested",
            ).length;
        }
        const caption = recorded
            ? "Handoffs measure output and mail selected for local prompts, including repeat dispatches. Provider receipt and reading are unknown."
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
        workers = new Map(
            (current.terminal?.workers || []).map((w) => [w.id, w]),
        );
        ({ links, byId, mail } = taskRoutes(ts));
        $("planned").hidden = recorded;
        $("payloadKey").hidden = !recorded;
        if (active && !ts.some((t) => t.id === active)) active = "";
        $("total").textContent = ts.length;
        $("outputs").textContent =
            (current.messages?.length || 0) + mail.length;
        $("summaries").hidden = !mail.some((m) => m.aggregated);
        if ($("summaries").hidden && $("mailFilter").value === "aggregated")
            $("mailFilter").value = "";
        const claims = current.evidence;
        $("claims").hidden = !claims?.length && claims !== null;
        if ($("claims").hidden && detail === "claims") detail = "messages";
        const needsReview = claims?.filter(
            (c) => c.state !== "supported",
        ).length;
        $("attention").hidden = !needsReview && claims !== null;
        $("attention").textContent = needsReview || "!";
        $("attention").title = claims
            ? needsReview + " need review"
            : "Claim details unavailable";
        $("attention").setAttribute("aria-label", $("attention").title);
        if (detail !== "claims") {
            previousClaims = undefined;
            claimLimit = 64;
        }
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
        for (const id of ["tasks", "messages", "claims", "checks"])
            $(id).setAttribute("aria-pressed", id === detail);
        if (detail !== "messages") {
            messageLimit = messagePage;
            $("newPosts").hidden = true;
            messageRows.clear();
        }
        $("find").hidden = detail === "checks";
        $("phase").hidden = detail !== "tasks";
        $("mailFilter").hidden = detail !== "messages";
        $("claimFilter").hidden = detail !== "claims";
        $("look").placeholder =
            detail === "messages"
                ? "Search messages or @agent"
                : detail === "claims"
                  ? "Search claims or source tasks"
                  : ts.some((t) => t.schedule?.length)
                    ? "Search tasks, agents or reasons"
                    : "Search tasks, agents or roles";
        $("look").setAttribute("aria-label", $("look").placeholder);
        const phase = $("phase");
        const selfChecks = ts.filter(selfChecked).length;
        $("selfChecks").hidden = !selfChecks;
        $("selfChecks").textContent =
            selfChecks + (selfChecks === 1 ? " self-check" : " self-checks");
        for (const [key, label, count] of [
            [
                "working",
                "Working",
                ts.filter((t) => working(display(t))).length,
            ],
            ["reassigned", "Reassigned", ts.filter(reassigned).length],
            ["self-checked", "Self-checks", selfChecks],
        ]) {
            let option = phase.querySelector('[value="' + key + '"]');
            if (count) {
                if (!option) {
                    option = new Option(label, key);
                    phase.add(option, 1);
                }
                option.text = label + " (" + count + ")";
            } else if (option) {
                if (option.selected) phase.value = "";
                option.remove();
            }
        }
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
            messageRows.clear();
            previousClaims = undefined;
            $("claims").hidden = $("claimFilter").hidden = true;
            lastDrawing = lastEdges = frame = edges = marks = undefined;
            nodes.clear();
            $("dense").hidden = $("newPosts").hidden = true;
            $("now").hidden = $("selfChecks").hidden = true;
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
        $("stats").onclick = missionReport;
        render();
        showSync();
    }
    selector.onchange = () => {
        chooseFirst = false;
        taskLimit = handoffLimit = taskBatch;
        messageLimit = messagePage;
        previous = null;
        messageRows.clear();
        $("stream").scrollTop = 0;
        $("newPosts").hidden = true;
        detail = "messages";
        active = "";
        $("look").value = $("mailFilter").value = "";
        $("claimFilter").value = "";
        $("phase").replaceChildren(new Option("All states", ""));
        reset();
        select();
    };
    $("reset").onclick = () => focus("");
    $("selfChecks").onclick = () => openTask("", "self-checked");
    for (const id of ["tasks", "messages", "claims", "checks"])
        $(id).onclick = () => {
            detail = id;
            render();
            $("stream").scrollTop = 0;
        };
    $("look").oninput =
        $("phase").onchange =
        $("claimFilter").onchange =
        $("mailFilter").onchange =
            () => {
                taskLimit = handoffLimit = taskBatch;
                claimLimit = 64;
                messageLimit = messagePage;
                $("newPosts").hidden = true;
                messageRows.clear();
                $("stream").scrollTop = 0;
                renderList();
            };
    new ResizeObserver(draw).observe(graph);
    let stream, watchdog, reconnect;
    function touch() {
        clearTimeout(watchdog);
        watchdog = setTimeout(lost, 11500);
        showSync();
    }
    function showSync() {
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
        runs = [];
        if (previous !== undefined) previous = null;
        if (selector.value) {
            current = null;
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
        $("live").inert = true;
        $("progress").textContent = "Last known state";
    }
    function load(missions) {
        const first = previous === undefined;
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
        $("live").inert = false;
        const key =
            JSON.stringify(runs.find((m) => m.label === selector.value)) || "";
        if (key !== previous && (first || selector.value)) {
            select();
        }
        previous = key;
        touch();
    }
    function connect() {
        watchdog = setTimeout(lost, 11500);
        stream = new EventSource("/events");
        stream.onerror = lost;
        stream.onmessage = (e) => {
            const { missions, errors = [] } = JSON.parse(e.data);
            const warning = $("missionErrors");
            const message = errors.join(" ");
            if (warning.textContent !== message) {
                warning.hidden = !message;
                warning.textContent = message;
            }
            load(missions);
        };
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
                previous = null;
                current = mission;
                if (changed) render();
                else activity();
            }
            touch();
        });
    }
    $("newPosts").onclick = () => {
        $("newPosts").hidden = true;
        $("stream").scrollTop = unread?.isConnected ? unread.offsetTop : 0;
    };
    $("stream").onscroll = () => {
        const pane = $("stream");
        if (
            !$("newPosts").hidden &&
            unread?.isConnected &&
            unread.offsetTop >= pane.scrollTop &&
            unread.offsetTop < pane.scrollTop + pane.clientHeight
        )
            $("newPosts").hidden = true;
    };
    connect();
}
