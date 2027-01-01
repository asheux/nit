"use strict";

// Layout uses the complete workload once. The replay builds its own visible
// edges and counters from the filtered prefix, including after a backwards seek.
function makeGraph({ agents, events, onTeam, onAgent }) {
    const byId = new Map(agents.map((a) => [a.id, a]));
    const teams = new Map();
    const colors = { Codex: "#55e2da", Claude: "#b5a1ff" };
    const reduced = matchMedia("(prefers-reduced-motion: reduce)");
    const el = (id) => document.getElementById(id);
    const svg = el("network"),
        tip = el("tooltip");
    const clamp = (x, lo, hi) => Math.max(lo, Math.min(x, hi));
    const node = (parent, tag, attrs = {}) => {
        const n = document.createElementNS(svg.namespaceURI, tag);
        for (const [key, value] of Object.entries(attrs))
            n.setAttribute(key, value);
        parent.append(n);
        return n;
    };
    const layer = node(svg, "g");
    const routes = node(layer, "g", {
        "pointer-events": "none",
        fill: "none",
        "stroke-linecap": "round",
    });
    const markers = node(layer, "g");
    const people = new Map();
    for (const a of agents) {
        if (!teams.has(a.team))
            teams.set(a.team, { name: a.team, group: a.group, members: [] });
        teams.get(a.team).members.push(a);
    }
    const clusters = [...teams.values()];
    const links = [];
    for (const event of events) {
        const a = teams.get(event.team);
        for (const id of event.to) {
            const b = teams.get(byId.get(id).team);
            if (a !== b) links.push([a, b]);
        }
    }

    // Seed each four-team community in a different region of the canvas.
    // Strongly connected teams draw together while labels repel one another.
    const seeds = {
        World: [0.14, 0.31],
        Mobility: [0.42, 0.24],
        Exploration: [0.65, 0.3],
        Combat: [0.87, 0.32],
        Economy: [0.13, 0.7],
        Abilities: [0.39, 0.76],
        Feedback: [0.6, 0.69],
        Encounters: [0.84, 0.71],
    };
    const tau = 2 * Math.PI;
    function layout() {
        const W = 900,
            H = clamp((900 * h) / w, 445, 785);
        clusters.forEach((t, i) => {
            const [x, y] = seeds[t.group];
            const angle =
                (i * tau) / 4 +
                (t.group === "Abilities"
                    ? 2.6
                    : 0.58 + Math.sin(i - (i % 4)) * 0.28);
            t.x = x * W + 81 * Math.cos(angle);
            t.y = y * H + 80 * Math.sin(angle);
        });
        for (let round = 0; round < 170; round++) {
            for (const t of clusters) {
                const [x, y] = seeds[t.group];
                t.x += (x * W - t.x) * 0.006 + (0.5 * W - t.x) * 0.006;
                t.y += (y * H - t.y) * 0.006 + (0.5 * H - t.y) * 0.006;
            }
            for (const [a, b] of links) {
                const dx = b.x - a.x,
                    dy = b.y - a.y;
                const pull = 0.006 * (1 - 110 / Math.hypot(dx, dy));
                a.x += dx * pull;
                a.y += dy * pull;
                b.x -= dx * pull;
                b.y -= dy * pull;
            }
            for (let i = 0; i < clusters.length; i++) {
                const a = clusters[i];
                for (let j = 0; j < i; j++) {
                    const b = clusters[j],
                        dx = a.x - b.x,
                        dy = a.y - b.y;
                    const d = Math.hypot(dx / 123, dy / (H * 0.181));
                    const push =
                        Math.max(0, 1 / d - 1) * 0.36 + 0.002 / (d * d);
                    a.x += dx * push;
                    a.y += dy * push;
                    b.x -= dx * push;
                    b.y -= dy * push;
                }
                a.x = clamp(a.x, 68, W - 68);
                a.y = clamp(a.y, 55, H - 69);
            }
        }
        unit = Math.min(w / W, h / H);
        for (const t of clusters) {
            t.x *= w / W;
            t.y *= h / H;
        }
    }

    let w,
        h,
        unit,
        state = { list: [], team: "", playing: false };
    let detail = true,
        zoom = 1,
        offsetX = 0,
        offsetY = 0,
        drag = null,
        moved = false;
    let hovered = "",
        lastActive = "";
    function transform() {
        layer.setAttribute(
            "transform",
            "translate(" + offsetX + " " + offsetY + ") scale(" + zoom + ")",
        );
    }
    function scale(factor, x = w / 2, y = h / 2) {
        const next = clamp(zoom * factor, 0.65, 5);
        offsetX = x - ((x - offsetX) * next) / zoom;
        offsetY = y - ((y - offsetY) * next) / zoom;
        zoom = next;
        transform();
    }
    function fit() {
        zoom = 1;
        offsetX = offsetY = 0;
        transform();
    }
    el("plus").onclick = () => scale(1.3);
    el("minus").onclick = () => scale(1 / 1.3);
    el("fit").onclick = fit;
    svg.addEventListener(
        "wheel",
        (e) => {
            e.preventDefault();
            const r = svg.getBoundingClientRect();
            scale(
                Math.exp(-clamp(e.deltaY, -120, 120) * 0.002),
                e.clientX - r.left,
                e.clientY - r.top,
            );
        },
        { passive: false },
    );
    svg.onpointerdown = (e) => {
        if (e.button !== 0 || drag) return;
        moved = false;
        drag = {
            x: e.clientX,
            y: e.clientY,
            ox: offsetX,
            oy: offsetY,
            id: e.pointerId,
        };
        e.target.setPointerCapture(e.pointerId);
    };
    svg.onpointermove = (e) => {
        if (drag && drag.id === e.pointerId) {
            const dx = e.clientX - drag.x,
                dy = e.clientY - drag.y;
            if (Math.hypot(dx, dy) < 4 && !moved) return;
            moved = true;
            svg.classList.add("drag");
            tip.hidden = true;
            offsetX = drag.ox + dx;
            offsetY = drag.oy + dy;
            transform();
        }
    };
    svg.onpointerup =
        svg.onpointercancel =
        svg.onlostpointercapture =
            (e) => {
                if (drag?.id === e.pointerId) {
                    drag = null;
                    svg.classList.remove("drag");
                }
            };
    function show(e, t, a) {
        if (drag) return;
        const r = svg.getBoundingClientRect();
        tip.textContent = a
            ? "@" + a.id + " · " + a.backend + "\n" + a.team + " / " + a.role
            : t.name +
              " · " +
              t.group +
              "\n" +
              t.members.length +
              " agents · " +
              t.posts +
              " posts sent";
        tip.hidden = false;
        tip.style.left =
            clamp(e.clientX - r.left + 15, 5, w - tip.offsetWidth - 5) + "px";
        tip.style.top =
            clamp(e.clientY - r.top + 15, 5, h - tip.offsetHeight - 5) + "px";
    }
    function select(n, fn) {
        n.onclick = (e) => {
            e.stopPropagation();
            if (!moved || e.detail === 0) {
                tip.hidden = true;
                fn();
            }
        };
        n.onkeydown = (e) => {
            if (e.key === "Enter" || e.key === " ") {
                e.stopPropagation();
                e.preventDefault();
                fn();
            }
        };
    }
    function build() {
        markers.replaceChildren();
        people.clear();
        const u = unit;
        for (const [i, t] of clusters.entries()) {
            const g = (t.node = node(markers, "g", {
                class: "team",
                role: "button",
                tabindex: 0,
                "aria-label": "Filter " + t.name,
                transform: "translate(" + t.x + " " + t.y + ")",
            }));
            select(g, () => onTeam(t.name === state.team ? "" : t.name));
            g.onpointerenter = () => {
                hovered = t.name;
                paint();
            };
            g.onpointermove = (e) => show(e, t, byId.get(e.target.dataset.id));
            g.onpointerleave = () => {
                hovered = "";
                tip.hidden = true;
                paint();
            };
            t.halo = node(g, "circle", {
                r: 29 * u,
                fill: "#55e2da",
                "fill-opacity": 0,
                "stroke-width": 1.3 * u,
            });
            if (detail) {
                for (const a of t.members) {
                    const j = [
                        "Lead",
                        "Builder",
                        "Tester",
                        "Reviewer",
                        "Integrator",
                    ].indexOf(a.role);
                    const angle = (j * tau) / 5 + i * 1.42;
                    const d = u * (19 + 3 * Math.sin(j * 4 + i));
                    const dx = Math.cos(angle) * d,
                        dy = Math.sin(angle) * d;
                    const p = node(g, "g", {
                        class: "person",
                        transform: "translate(" + dx + " " + dy + ")",
                    });
                    const glow = node(p, "circle", {
                        r: 9 * u,
                        fill: colors[a.backend],
                        "fill-opacity": 0.11,
                    });
                    const dot = node(p, "circle", {
                        r: 4.8 * u,
                        fill: colors[a.backend],
                        stroke: "#0e1922",
                        "stroke-width": u,
                    });
                    node(p, "circle", {
                        r: 10 * u,
                        fill: "transparent",
                        "data-id": a.id,
                    });
                    people.set(a.id, { x: t.x + dx, y: t.y + dy, glow, dot });
                    select(p, () => onAgent(a.id));
                }
            } else {
                const r = 17 * u;
                node(g, "circle", {
                    r,
                    fill: "#0c1824",
                    stroke: colors.Claude,
                    "stroke-width": 4 * u,
                });
                const fraction =
                    t.members.filter((a) => a.backend === "Codex").length /
                    t.members.length;
                node(g, "circle", {
                    r,
                    fill: "none",
                    stroke: colors.Codex,
                    "stroke-width": 4 * u,
                    "stroke-dasharray": r * tau * fraction + " " + r * tau,
                    transform: "rotate(-90)",
                });
                t.count = node(g, "text", { y: 4.5 * u, "font-size": 13 * u });
            }
            const label = node(g, "text", {
                y: (detail ? 43 : 36) * u,
                "font-size": Math.max(8, 13.5 * u),
            });
            label.textContent = t.name;
        }
    }
    function mode(next) {
        if (!w || !h) return;
        detail = next;
        el("teams").setAttribute("aria-pressed", !next);
        el("agents").setAttribute("aria-pressed", next);
        hovered = "";
        tip.hidden = true;
        build();
        paint();
    }
    el("teams").onclick = () => mode(false);
    el("agents").onclick = () => mode(true);

    function paint() {
        if (!w || !h) return;
        const { list, team, playing, activeId } = state;
        const active = list.find((e) => e.id === activeId) || list.at(-1);
        const hotTeams = new Set(),
            hotAgents = new Set(),
            involved = new Set();
        const edges = new Map();
        for (const t of clusters) t.posts = 0;
        for (const e of list) {
            teams.get(e.team).posts++;
            involved.add(e.team);
            if (active === e) {
                hotAgents.add(e.from);
                hotTeams.add(e.team);
            }
            for (const id of e.to) {
                const target = byId.get(id).team;
                involved.add(target);
                if (active === e) {
                    hotAgents.add(id);
                    hotTeams.add(target);
                }
                const start = detail ? e.from : e.team,
                    end = detail ? id : target;
                if (start === end) continue;
                const key = start < end ? start + "|" + end : end + "|" + start;
                const old = edges.get(key);
                if (old?.hot) {
                    old.weight++;
                    continue;
                }
                edges.set(key, {
                    start,
                    end,
                    e,
                    target,
                    weight: (old?.weight || 0) + 1,
                    hot: active === e,
                });
            }
        }
        routes.replaceChildren();
        const coords = detail ? people : teams;
        for (const { start, end, e, target, weight, hot } of [
            ...edges.values(),
        ].sort((a, b) => a.hot - b.hot)) {
            const a = coords.get(start),
                b = coords.get(end);
            const dx = b.x - a.x,
                dy = b.y - a.y,
                len = Math.hypot(dx, dy);
            const focused = hovered && [e.team, target].includes(hovered);
            const cross = e.team !== target;
            const color = ["conflict", "stale"].includes(e.kind)
                ? "#ffc16f"
                : e.kind === "evidence"
                  ? "#70dca9"
                  : colors[byId.get(e.from).backend];
            const width = unit * (hot ? 2.8 : 0.8 + 0.48 * Math.sqrt(weight));
            const opacity = hot
                ? 1
                : focused
                  ? 0.93
                  : hovered
                    ? 0.1
                    : cross
                      ? 0.55
                      : 0.46;
            const bend = (cross ? 0.065 : 0.08) * (start < end ? 1 : -1);
            const cx = (a.x + b.x) / 2 - dy * bend,
                cy = (a.y + b.y) / 2 + dx * bend;
            const d =
                "M" +
                a.x +
                " " +
                a.y +
                " Q" +
                cx +
                " " +
                cy +
                " " +
                b.x +
                " " +
                b.y;
            const path = node(routes, "path", {
                d,
                stroke: color,
                "stroke-width": width,
                opacity,
            });
            if (hot) {
                const size = Math.min(len * 0.19, 7 * unit);
                const mx = (a.x + b.x + 2 * cx) / 4,
                    my = (a.y + b.y + 2 * cy) / 4;
                node(routes, "path", {
                    d:
                        "M-" +
                        size +
                        " -" +
                        size * 0.72 +
                        " L" +
                        size +
                        " 0 L-" +
                        size +
                        " " +
                        size * 0.72 +
                        "Z",
                    fill: color,
                    transform:
                        "translate(" +
                        mx +
                        " " +
                        my +
                        ") rotate(" +
                        (Math.atan2(dy, dx) * 360) / tau +
                        ")",
                });
                if (playing && !reduced.matches && lastActive !== active.id) {
                    path.animate(
                        [
                            {
                                strokeDasharray: 2 * len,
                                strokeDashoffset: 2 * len,
                            },
                            { strokeDasharray: 2 * len, strokeDashoffset: 0 },
                        ],
                        { duration: 220 },
                    );
                }
            }
        }
        lastActive = active?.id;
        for (const t of clusters) {
            const hot = hotTeams.has(t.name),
                selected = team === t.name;
            const focus = selected || t.name === hovered;
            if (!detail) t.count.textContent = t.posts;
            t.node.setAttribute(
                "aria-label",
                t.name +
                    ", " +
                    t.members.length +
                    " agents, " +
                    t.posts +
                    " posts. Filter team",
            );
            t.node.classList.toggle("active", hot || focus);
            t.node.setAttribute("aria-pressed", selected);
            t.node.setAttribute(
                "opacity",
                team && !involved.has(t.name) && !focus ? 0.28 : 1,
            );
            t.halo.setAttribute(
                "stroke",
                focus ? "#55e2da" : hot ? "#d7f4ff" : "none",
            );
            t.halo.setAttribute("fill-opacity", focus ? 0.15 : hot ? 0.08 : 0);
        }
        for (const [id, p] of people) {
            const hot = hotAgents.has(id);
            p.glow.setAttribute("fill-opacity", hot ? 0.42 : 0.1);
            p.dot.setAttribute("stroke", hot ? "#fff" : "#0e1922");
        }
    }
    function resize() {
        w = svg.clientWidth;
        h = svg.clientHeight;
        if (!w || !h) return;
        tip.hidden = true;
        hovered = "";
        layout();
        fit();
        build();
        paint();
    }
    resize();
    new ResizeObserver(resize).observe(svg);
    return (next) => {
        state = next;
        paint();
    };
}
