'use client';

import React, { useMemo, useState } from 'react';

interface GraphNode {
  id: string;
  node_type: string;
  name: string;
  path?: string;
}

interface GraphEdge {
  source_id: string;
  target_id: string;
  edge_type: string;
}

const NODE_STYLE: Record<string, { stroke: string; tagBg: string; tagFg: string; label: string }> = {
  file: { stroke: '#71717a', tagBg: '#27272a', tagFg: '#f4f4f5', label: 'SRC' },
  test: { stroke: '#22c55e', tagBg: '#14532d', tagFg: '#86efac', label: 'TEST' },
  config: { stroke: '#a1a1aa', tagBg: '#27272a', tagFg: '#d4d4d8', label: 'CFG' },
  ci_fix: { stroke: '#38bdf8', tagBg: '#0c4a6e', tagFg: '#7dd3fc', label: 'CI FIX' },
  incident: { stroke: '#ff4d00', tagBg: '#ff4d00', tagFg: '#09090b', label: 'INCIDENT' },
};

const EDGE_META: Record<string, { color: string; label: string }> = {
  IMPORTS: { color: '#a1a1aa', label: 'IMPORTS' },
  TESTS: { color: '#22c55e', label: 'TESTS' },
  CONFIGURES: { color: '#71717a', label: 'CONFIGURES' },
  FAILED_IN: { color: '#38bdf8', label: 'FAILED_IN' },
  CAUSED_INCIDENT: { color: '#ff4d00', label: 'CAUSED_INCIDENT' },
};

function cleanEventTitle(node: GraphNode): { title: string; subtitle: string } {
  const raw = (node.name || '').trim();
  if (node.node_type === 'ci_fix') {
    const stripped = raw.replace(/^CI Fix for [^:]+:\s*/i, '');
    return {
      title: stripped.length > 36 ? stripped.slice(0, 35) + '…' : stripped || raw,
      subtitle: raw.match(/^CI Fix for ([^:]+):/i)?.[1] ? `job: ${raw.match(/^CI Fix for ([^:]+):/i)![1]}` : 'sandbox fix',
    };
  }
  return {
    title: raw.length > 36 ? raw.slice(0, 35) + '…' : raw,
    subtitle: node.node_type === 'incident' ? 'production / staging rollback' : node.path || node.node_type,
  };
}

export function Neo4jGraphCanvas({ nodes, edges }: { nodes: GraphNode[]; edges: GraphEdge[] }) {
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [hoveredId, setHoveredId] = useState<string | null>(null);

  const activeId = hoveredId || selectedId;

  const layout = useMemo(() => {
    const typeOrder: Record<string, number> = { config: 0, file: 1, test: 2 };
    const leftNodes = nodes
      .filter((n) => ['config', 'file', 'test'].includes(n.node_type))
      .sort((a, b) => (typeOrder[a.node_type] ?? 9) - (typeOrder[b.node_type] ?? 9) || (a.path || a.name).localeCompare(b.path || b.name));

    const rightNodes = nodes
      .filter((n) => !['config', 'file', 'test'].includes(n.node_type))
      .sort((a, b) => (a.node_type === 'incident' ? -1 : 1) - (b.node_type === 'incident' ? -1 : 1) || a.id.localeCompare(b.id));

    const leftW = 240;
    const rightW = 300;
    const nodeH = 52;
    const rowGap = 20;
    const topPad = 56;
    const botPad = 32;

    const leftX = 96; // Leaves 96px left bus lane for intra-column IMPORTS / TESTS routing
    const rightX = 560; // Leaves 224px open PCB fan-out routing spine with ZERO obstacles
    const width = 900;

    const leftTotalH = leftNodes.length * nodeH + Math.max(0, leftNodes.length - 1) * rowGap;
    const rightTotalH = rightNodes.length * nodeH + Math.max(0, rightNodes.length - 1) * rowGap;
    const contentH = Math.max(220, leftTotalH, rightTotalH);
    const height = topPad + contentH + botPad;

    const pos = new Map<string, { x: number; y: number; w: number; h: number; side: 'left' | 'right'; node: GraphNode }>();

    const leftStartY = topPad + (contentH - leftTotalH) / 2;
    leftNodes.forEach((node, i) => {
      pos.set(node.id, {
        x: leftX,
        y: leftStartY + i * (nodeH + rowGap),
        w: leftW,
        h: nodeH,
        side: 'left',
        node,
      });
    });

    const rightStartY = topPad + (contentH - rightTotalH) / 2;
    rightNodes.forEach((node, i) => {
      pos.set(node.id, {
        x: rightX,
        y: rightStartY + i * (nodeH + rowGap),
        w: rightW,
        h: nodeH,
        side: 'right',
        node,
      });
    });

    // Compute per-target port distribution so multiple edges entering one node fan cleanly like a PCB bus
    const targetBuckets = new Map<string, number[]>();
    const sourceBuckets = new Map<string, number[]>();
    edges.forEach((e, idx) => {
      const s = pos.get(e.source_id);
      const t = pos.get(e.target_id);
      if (!s || !t) return;
      if (s.side !== t.side) {
        targetBuckets.set(e.target_id, [...(targetBuckets.get(e.target_id) || []), idx]);
        sourceBuckets.set(e.source_id, [...(sourceBuckets.get(e.source_id) || []), idx]);
      }
    });

    const routedEdges = edges
      .map((e, idx) => {
        const s = pos.get(e.source_id);
        const t = pos.get(e.target_id);
        if (!s || !t) return null;
        const meta = EDGE_META[e.edge_type] || { color: '#71717a', label: e.edge_type };

        if (s.side === 'left' && t.side === 'left') {
          // Clean orthogonal elbow in the dedicated left bus lane (x < leftX)
          const laneOffset = 22 + (idx % 4) * 14;
          const bx = Math.max(18, leftX - laneOffset);
          const sy = s.y + s.h / 2;
          const ty = t.y + t.h / 2;
          const r = 6;
          const dir = ty > sy ? 1 : -1;
          const d = `M ${s.x} ${sy} L ${bx + r} ${sy} Q ${bx} ${sy} ${bx} ${sy + dir * r} L ${bx} ${ty - dir * r} Q ${bx} ${ty} ${bx + r} ${ty} L ${t.x - 4} ${ty}`;
          return { edge: e, d, lx: bx - 4, ly: (sy + ty) / 2, anchor: 'end' as const, color: meta.color, label: meta.label };
        }

        // Cross-column open PCB ribbon curve (left -> right)
        const sList = sourceBuckets.get(e.source_id) || [idx];
        const tList = targetBuckets.get(e.target_id) || [idx];
        const sSlot = sList.indexOf(idx);
        const tSlot = tList.indexOf(idx);
        const sy = s.y + ((sSlot + 1) / (sList.length + 1)) * s.h;
        const ty = t.y + ((tSlot + 1) / (tList.length + 1)) * t.h;
        const sx = s.x + s.w;
        const tx = t.x - 4;
        const midX = sx + (tx - sx) * (0.42 + ((idx % 3) * 0.08));
        const d = `M ${sx} ${sy} C ${midX} ${sy}, ${midX} ${ty}, ${tx} ${ty}`;
        return { edge: e, d, lx: (sx + tx) / 2, ly: (sy + ty) / 2 - 6, anchor: 'middle' as const, color: meta.color, label: meta.label };
      })
      .filter(Boolean) as Array<{
      edge: GraphEdge;
      d: string;
      lx: number;
      ly: number;
      anchor: 'middle' | 'end';
      color: string;
      label: string;
    }>;

    return { pos, width, height, routedEdges, leftX, leftW, rightX, rightW };
  }, [nodes, edges]);

  const connectedNodeIds = useMemo(() => {
    if (!activeId) return null;
    const set = new Set<string>([activeId]);
    edges.forEach((e) => {
      if (e.source_id === activeId) set.add(e.target_id);
      if (e.target_id === activeId) set.add(e.source_id);
    });
    return set;
  }, [activeId, edges]);

  const selectedNode = selectedId ? nodes.find((n) => n.id === selectedId) || null : null;

  if (nodes.length === 0) {
    return (
      <div className="border border-dashed border-[var(--sw-line)] p-10 text-center font-mono text-xs text-[var(--sw-muted)]">
        NO NEO4J TOPOLOGY FOR THIS REPOSITORY — SYNC INDEX TO BUILD CODE GRAPH
      </div>
    );
  }

  return (
    <div className="space-y-3">
      {/* Crisp Schematic Legend Bar */}
      <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-2 border border-[var(--sw-line)] bg-[var(--sw-recess)] font-mono text-[10px]">
        <div className="flex flex-wrap items-center gap-4">
          {Object.entries(EDGE_META).map(([k, m]) => (
            <span key={k} className="inline-flex items-center gap-1.5 text-[var(--sw-muted)]">
              <span className="h-[2px] w-4 inline-block" style={{ backgroundColor: m.color }} />
              <span>{m.label}</span>
            </span>
          ))}
        </div>
        <span className="text-[var(--sw-muted)]">HOVER / CLICK NODE TO ISOLATE BLAST RADIUS</span>
      </div>

      {/* Zero-Overlap PCB Schematic Canvas */}
      <div className="border border-[var(--sw-line)] bg-[#060608] overflow-x-auto">
        <svg viewBox={`0 0 ${layout.width} ${layout.height}`} className="w-full min-w-[760px] h-auto select-none">
          <defs>
            <pattern id="sw-pcb-grid-v2" width="24" height="24" patternUnits="userSpaceOnUse">
              <path d="M 24 0 L 0 0 0 24" fill="none" stroke="#15151a" strokeWidth="1" />
            </pattern>
            {Object.entries(EDGE_META).map(([type, meta]) => (
              <marker
                key={type}
                id={`arrow-v2-${type}`}
                viewBox="0 0 10 10"
                refX="8"
                refY="5"
                markerWidth="5"
                markerHeight="5"
                orient="auto-start-reverse"
              >
                <path d="M 0 1.5 L 10 5 L 0 8.5 z" fill={meta.color} />
              </marker>
            ))}
          </defs>

          <rect width={layout.width} height={layout.height} fill="url(#sw-pcb-grid-v2)" />

          {/* Column Headers */}
          <text x={layout.leftX} y="28" fill="#71717a" className="text-[10px] font-mono">
            01 // REPOSITORY FILES &amp; TESTS
          </text>
          <text x={layout.rightX} y="28" fill="#ff4d00" className="text-[10px] font-mono">
            02 // ORGANIZATIONAL MEMORY (CI FIXES &amp; INCIDENTS)
          </text>

          {/* Subtle column divider rail */}
          <line x1={layout.leftX + layout.leftW + 105} y1="42" x2={layout.leftX + layout.leftW + 105} y2={layout.height - 16} stroke="#1a1a20" strokeDasharray="3 4" />

          {/* Routed Edges */}
          {layout.routedEdges.map((item, i) => {
            const isHighlighted =
              !activeId || item.edge.source_id === activeId || item.edge.target_id === activeId;
            return (
              <g key={`${item.edge.source_id}-${item.edge.target_id}-${i}`} style={{ transition: 'opacity 140ms ease' }} opacity={isHighlighted ? 1 : 0.12}>
                <path
                  d={item.d}
                  fill="none"
                  stroke={item.color}
                  strokeWidth={activeId && isHighlighted ? '2' : '1.4'}
                  strokeOpacity={activeId && isHighlighted ? '0.95' : '0.72'}
                  markerEnd={`url(#arrow-v2-${item.edge.edge_type})`}
                />
                {/* Show clean edge pill ONLY when isolated via hover/selection to prevent label collisions */}
                {activeId && isHighlighted && (
                  <g>
                    <rect
                      x={item.anchor === 'end' ? item.lx - 64 : item.lx - 46}
                      y={item.ly - 9}
                      width={item.anchor === 'end' ? 62 : 92}
                      height="15"
                      rx="2"
                      fill="#09090c"
                      stroke={item.color}
                      strokeWidth="0.8"
                    />
                    <text
                      x={item.anchor === 'end' ? item.lx - 33 : item.lx}
                      y={item.ly + 1.5}
                      textAnchor="middle"
                      fill={item.color}
                      className="text-[8px] font-mono font-semibold"
                    >
                      {item.label}
                    </text>
                  </g>
                )}
              </g>
            );
          })}

          {/* Nodes */}
          {Array.from(layout.pos.values()).map(({ x, y, w, h, side, node }) => {
            const st = NODE_STYLE[node.node_type] || NODE_STYLE.file;
            const isSelected = selectedId === node.id;
            const isDimmed = connectedNodeIds !== null && !connectedNodeIds.has(node.id);
            const degree = edges.filter((e) => e.source_id === node.id || e.target_id === node.id).length;

            const titleText =
              side === 'left'
                ? (node.path || node.name).slice(0, 28)
                : cleanEventTitle(node).title;
            const subText =
              side === 'left'
                ? `${degree} link${degree === 1 ? '' : 's'}`
                : cleanEventTitle(node).subtitle;

            return (
              <g
                key={node.id}
                transform={`translate(${x}, ${y})`}
                role="button" tabIndex={0} aria-label={node.name || node.id} aria-pressed={isSelected}
                onKeyDown={event => {
                  if (event.key === 'Enter' || event.key === ' ') {
                    event.preventDefault();
                    setSelectedId(isSelected ? null : node.id);
                  }
                }}
                onClick={() => setSelectedId(isSelected ? null : node.id)}
                onMouseEnter={() => setHoveredId(node.id)}
                onMouseLeave={() => setHoveredId(null)}
                className="cursor-pointer"
                style={{ transition: 'opacity 140ms ease' }}
                opacity={isDimmed ? 0.2 : 1}
              >
                <rect
                  width={w}
                  height={h}
                  rx="2"
                  fill={isSelected ? '#17171d' : '#0d0d11'}
                  stroke={isSelected || hoveredId === node.id ? '#ff4d00' : st.stroke}
                  strokeWidth={isSelected || hoveredId === node.id ? '1.8' : '1'}
                />
                {/* Left color bar accent */}
                <rect x="0" y="0" width="3" height={h} fill={st.stroke} />
                {/* Badge */}
                <rect x="11" y="8" width={st.label.length * 6.2 + 10} height="13" rx="1" fill={st.tagBg} />
                <text x={11 + (st.label.length * 6.2 + 10) / 2} y="17" textAnchor="middle" fill={st.tagFg} className="text-[8px] font-mono font-bold">
                  {st.label}
                </text>
                {/* Right micro subtitle */}
                <text x={w - 10} y="17" textAnchor="end" fill="#71717a" className="text-[9px] font-mono">
                  {subText}
                </text>
                {/* Main Title */}
                <text x="11" y="39" fill="#f4f4f5" className="text-[11px] font-mono font-medium">
                  {titleText}
                </text>
              </g>
            );
          })}
        </svg>
      </div>

      {/* Detailed Node Inspector */}
      {selectedNode && (
        <div className="sw-panel px-4 py-3 flex flex-wrap items-start justify-between gap-3 font-mono text-xs">
          <div className="space-y-1 min-w-0 flex-1">
            <div className="flex items-center gap-2">
              <span className="text-[#ff4d00] font-semibold uppercase">[{selectedNode.node_type}]</span>
              <span className="text-[var(--sw-ink)] font-semibold break-all">{selectedNode.name}</span>
            </div>
            <div className="text-[11px] text-[var(--sw-muted)]">
              ID={selectedNode.id} {selectedNode.path ? `· PATH=${selectedNode.path}` : ''}
            </div>
            <div className="flex flex-wrap gap-1.5 pt-1">
              {edges
                .filter((e) => e.source_id === selectedNode.id || e.target_id === selectedNode.id)
                .map((e, i) => {
                  const otherId = e.source_id === selectedNode.id ? e.target_id : e.source_id;
                  const other = nodes.find((n) => n.id === otherId);
                  const dir = e.source_id === selectedNode.id ? '→' : '←';
                  return (
                    <span key={i} className="border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2 py-0.5 text-[10px] text-[var(--sw-ink)]">
                      {dir} <span style={{ color: EDGE_META[e.edge_type]?.color }}>{e.edge_type}</span> {(other?.path || other?.name || otherId).slice(0, 32)}
                    </span>
                  );
                })}
            </div>
          </div>
          <button onClick={() => setSelectedId(null)} className="sw-btn-ghost px-2.5 py-1">CLOSE</button>
        </div>
      )}
    </div>
  );
}
