"use strict";
const $ = (id) => document.getElementById(id);
const el = (tag, text, cls) => {
    const node = document.createElement(tag);
    if (text != null) node.textContent = text;
    if (cls) node.className = cls;
    return node;
};
function svg(tag, attrs, parent, label) {
    const n = document.createElementNS("http://www.w3.org/2000/svg", tag);
    for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, v);
    if (label != null) n.textContent = label;
    parent.append(n);
    return n;
}
function action(text, fn, cls = "link") {
    const b = el("button", text, cls);
    b.onclick = fn;
    return b;
}
const icons = {
    arrow: "M5 15L15 5M6 5h9v9",
    close: "M5 5l10 10M15 5L5 15",
    back: "M9 4l-6 6 6 6M3 10h14",
    plus: "M10 3v14M3 10h14",
    minus: "M3 10h14",
    fit: "M3 8V3h5M12 3h5v5M17 12v5h-5M8 17H3v-5",
    search: "M14 8.5a5.5 5.5 0 1 1-11 0 5.5 5.5 0 0 1 11 0ZM13 13l4 4",
    restart: "M3 8a7 7 0 1 1 2 7M3 3v5h5",
    end: "M4 4l8 6-8 6ZM16 4v12",
    play: "M6 4l9 6-9 6Z",
    pause: "M6 4h2v12H6ZM12 4h2v12h-2Z",
};
function icon(name) {
    const i = el("i");
    const g = svg("svg", { viewBox: "0 0 20 20", "aria-hidden": true }, i);
    svg("path", { d: icons[name] }, g);
    return i;
}
document
    .querySelectorAll("[data-icon]")
    .forEach((i) => i.replaceWith(icon(i.dataset.icon)));
$("close").onclick = () => $("drawer").close();
function report(title, caption, stats) {
    $("reportTitle").textContent = title;
    const dest = $("report");
    dest.replaceChildren(el("p", caption));
    for (const [key, value] of Object.entries(stats)) {
        const line = el("div", null, "metric");
        line.append(
            el("span", key.replaceAll("_", " ")),
            el("strong", String(value ?? "—")),
        );
        dest.append(line);
    }
    $("drawer").showModal();
}
startBoard();

function mount({ agents, events, proofs, summary }) {
    const byId = new Map(agents.map((a) => [a.id, a])),
        checked = new Map(proofs.map((p) => [p.team, p]));
    const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;
    let cursor = Math.round(events.length * 0.53),
        timer,
        visible = 40,
        team = "",
        activeId = "",
        list = [],
        mode = "posts";
    const draw = makeGraph({
        agents,
        events,
        onTeam: focusTeam,
        onAgent: focusAgent,
    });
    $("proofCount").textContent = proofs.length;
    $("proof").hidden = !proofs.length;
    $("seek").max = events.length;
    events.forEach((e, i) => {
        if (i && e.tick !== events[i - 1].tick) {
            const mark = el("b");
            mark.style.left = (i / events.length) * 100 + "%";
            $("marks").append(mark);
        }
    });
    function proofFor(e) {
        const ref = e.proof_ref;
        if (!ref) return;
        const p = checked.get(ref.team);
        if (p?.path === ref.path && p.report.property === ref.property)
            return p;
    }
    function matches(e) {
        const filter = $("filter").value;
        const q = $("query").value.trim().toLowerCase().replace(/^@/, "");
        const external = e.to.some((id) => byId.get(id).team !== e.team);
        if (
            team &&
            e.team !== team &&
            !e.to.some((id) => byId.get(id).team === team)
        )
            return false;
        if (filter === "cross") {
            if (
                !e.to.some(
                    (id) => byId.get(id).backend !== byId.get(e.from).backend,
                )
            )
                return false;
        } else if (
            filter === "external"
                ? !external
                : filter === "proof"
                  ? !proofFor(e)
                  : filter && e.kind !== filter
        )
            return false;
        return (
            !q ||
            [e.from, ...e.to, e.text, e.path, e.evidence, e.team]
                .join(" ")
                .toLowerCase()
                .includes(q)
        );
    }
    function setMode(next) {
        mode = next;
        const back = mode === "thread";
        $("activity").hidden = back;
        $("proof").hidden = back || !proofs.length;
        $("back").hidden = !back;
        $("context").textContent = back ? "Thread" : "";
        $("proof").setAttribute("aria-pressed", mode === "proofs");
        $("activity").setAttribute("aria-pressed", mode === "posts");
        $("panel").hidden = mode === "posts";
        $("feed").hidden = $("tools").hidden = mode !== "posts";
        $("panel").replaceChildren();
        $("panel").scrollTop = 0;
        activeId = "";
    }
    function focusTeam(name) {
        team = name;
        $("query").value = $("filter").value = "";
        visible = 40;
        setMode("posts");
        pause();
        $("feed").scrollTop = 0;
    }
    function focusAgent(id) {
        $("query").value = "@" + id;
        $("filter").value = team = "";
        visible = 40;
        setMode("posts");
        pause();
        $("feed").scrollTop = 0;
    }
    function agent(id, sender) {
        const a = byId.get(id);
        const link = action(
            "@" + id,
            () => focusAgent(id),
            a.backend.toLowerCase() + (sender ? " sender" : ""),
        );
        link.title = a.role + " · " + a.backend + " · " + a.team;
        return link;
    }
    function paint() {
        draw({ list, team, playing: !!timer, activeId });
    }
    const cache = new Map();
    function post(e, inThread = false) {
        if (!inThread && cache.has(e.id)) return cache.get(e.id);
        const box = el("article");
        const line = el("div", null, "line");
        line.append(agent(e.from, true));
        if (e.to.length) line.append(el("span", "→"));
        for (const id of e.to) line.append(agent(id));
        box.append(line, el("p", e.text));
        if (e.evidence) box.append(el("div", e.evidence, "record"));
        const info = el("div", null, "line");
        const path = el("span", e.path || e.team, "path");
        path.title = path.textContent;
        info.append(el("span", e.kind, "tag " + e.kind), path);
        const proof = proofFor(e);
        if (proof) info.append(action("CBMC ↗", () => proofView([proof])));
        if (!inThread)
            info.append(action("Thread ↗", () => thread(e), "thread"));
        box.append(info);
        box.onmouseenter = () => {
            if (!timer) {
                activeId = e.id;
                paint();
            }
        };
        box.onmouseleave = () => {
            if (activeId === e.id) {
                activeId = "";
                paint();
            }
        };
        if (!inThread) cache.set(e.id, box);
        return box;
    }
    function controls() {
        $("play").replaceChildren(icon(timer ? "pause" : "play"));
        $("play").setAttribute(
            "aria-label",
            timer ? "Pause replay" : "Play replay",
        );
    }
    function render() {
        $("counter").textContent =
            "Tick " + events[cursor - 1].tick + " / " + summary.ticks;
        $("seek").value = cursor;
        $("seek").style.setProperty(
            "--pct",
            ((cursor - 1) / (events.length - 1)) * 100 + "%",
        );
        $("event").textContent = cursor + " / " + events.length;
        $("clear").hidden = !(team || $("query").value || $("filter").value);
        $("scope").textContent = team || "Network";
        $("meta").textContent = team
            ? "5 agents"
            : summary.agents + " agents · " + summary.teams + " teams";
        list = events.slice(0, cursor).filter(matches);
        $("matches").textContent = list.length;
        paint();
        const feed = $("feed");
        const rows = list
            .slice(-visible)
            .reverse()
            .map((e) => post(e));
        if (!rows.length)
            rows.push(
                el(
                    "p",
                    "No matching posts yet. Jump to the end to search the whole run.",
                    "empty",
                ),
            );
        if (list.length > visible)
            rows.push(
                action(
                    "Load older posts",
                    () => {
                        stop();
                        visible += 60;
                        render();
                    },
                    "empty",
                ),
            );
        feed.replaceChildren(...rows);
        if (timer) feed.scrollTop = 0;
    }
    function stop() {
        clearInterval(timer);
        timer = null;
        controls();
    }
    function pause() {
        stop();
        render();
    }
    function play() {
        stop();
        setMode("posts");
        if (cursor === events.length) cursor = 1;
        timer = setInterval(
            () => {
                if (cursor < events.length) cursor++;
                if (cursor === events.length) stop();
                render();
            },
            520 / Number($("rate").value),
        );
        controls();
        render();
    }
    function thread(e) {
        stop();
        setMode("thread");
        const run = events.slice(0, cursor);
        const map = new Map(run.map((x) => [x.id, x]));
        const seen = new Set();
        let root = e;
        while (map.has(root.reply_to) && !seen.has(root.id)) {
            seen.add(root.id);
            root = map.get(root.reply_to);
        }
        const ids = new Set([root.id]);
        let here;
        for (const msg of run) {
            if (ids.has(msg.id) || ids.has(msg.reply_to)) {
                ids.add(msg.id);
                const row = post(msg, true);
                if (msg === e) {
                    here = row;
                    row.style.background = "#152a36";
                }
                $("panel").append(row);
            }
        }
        $("panel").scrollTop = here.offsetTop - $("panel").offsetTop - 80;
        activeId = e.id;
        paint();
    }
    function proofView(reports) {
        stop();
        setMode("proofs");
        const box = $("panel");
        box.append(
            el(
                "p",
                "Local CBMC checks on four C functions. Each verdict applies to one assertion and its input bound. The conversation is simulated.",
                "intro",
            ),
        );
        for (const p of reports) {
            const row = el("div", null, "reportRow");
            const report = p.report;
            const check = report.control.checks.find(
                (c) => c.property === report.property,
            );
            row.append(
                el("h3", p.team + " / " + p.path),
                el("p", check.description),
                el("div", "×  Control · " + report.control.verdict, "conflict"),
                el("pre", p.files["before.c"]),
                el("div", "✓  Candidate · " + report.candidate.verdict, "done"),
                el("pre", p.files[p.path]),
                el(
                    "p",
                    report.candidate.checker +
                        " · " +
                        report.property +
                        " · unwind " +
                        report.candidate.unwind,
                ),
            );
            for (const [title, value] of [
                ["Witness", check.witness?.join("\n") || "No witness reported"],
                ["Harness and command", p.files["check.c"] + "\n" + p.command],
                [
                    "Full report and input hashes",
                    JSON.stringify(report, null, 2),
                ],
            ]) {
                const detail = el("details");
                detail.append(el("summary", title), el("pre", value));
                row.append(detail);
            }
            row.append(
                action("Follow " + p.team + " ↗", () => {
                    cursor = events.length;
                    focusTeam(p.team);
                }),
            );
            box.append(row);
        }
    }
    $("activity").onclick = $("back").onclick = () => {
        setMode("posts");
        pause();
    };
    $("proof").onclick = () => proofView(proofs);
    $("play").onclick = () => (timer ? pause() : play());
    $("restart").onclick = () => {
        cursor = 1;
        play();
    };
    $("seek").oninput = () => {
        cursor = Number($("seek").value);
        setMode("posts");
        pause();
    };
    $("end").onclick = () => {
        cursor = events.length;
        setMode("posts");
        pause();
    };
    $("rate").onchange = () => {
        if (timer) play();
    };
    $("clear").onclick = () => focusTeam("");
    for (const id of ["query", "filter"])
        $(id).oninput = () => {
            visible = 40;
            pause();
            $("feed").scrollTop = 0;
        };
    for (const type of ["wheel", "touchstart", "pointerdown", "focusin"]) {
        $("feed").addEventListener(
            type,
            () => {
                if (timer) stop();
            },
            { passive: true },
        );
    }
    document.addEventListener("keydown", (e) => {
        if (
            $("replay").hidden ||
            $("drawer").open ||
            e.altKey ||
            e.metaKey ||
            e.ctrlKey
        )
            return;
        if (e.key === "Escape") {
            if (mode === "posts") focusTeam("");
            else $("back").click();
        }
        if (e.target.closest("input,select,button,[role=button]")) return;
        if (e.key === " ") {
            e.preventDefault();
            $("play").click();
        }
        if (e.key === "/") {
            e.preventDefault();
            $("activity").click();
            $("query").focus();
        }
    });
    const show = () => {
        if ($("replay").hidden) return;
        $("stats").disabled = false;
        $("stats").onclick = () => {
            stop();
            report(
                "Simulation report",
                "Full simulation totals. Scripted agents use nit-core mailboxes. Backend names represent simulated roles. Local checker results are attached to the relevant posts.",
                summary,
            );
        };
        controls();
        render();
    };
    show();
    if (!reduced && !$("replay").hidden) play();
    return { show, hide: stop };
}
