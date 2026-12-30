import { FeatureRole, MoveKind, type ToolpathIR } from "@chestnutlabs/toolpath-core";
import { describe, expect, it } from "vitest";
import { layer1Gaps } from "./gcodeAnalysis";

function box(x: number, y: number, size: number, layer: number, feature: number, into: {
  x0: number[]; y0: number[]; x1: number[]; y1: number[]; layer: number[]; feature: number[];
}) {
  const corners = [[x, y], [x + size, y], [x + size, y + size], [x, y + size], [x, y]];
  for (let i = 0; i < 4; i++) {
    const a = corners[i]!;
    const b = corners[i + 1]!;
    into.x0.push(a[0]!);
    into.y0.push(a[1]!);
    into.x1.push(b[0]!);
    into.y1.push(b[1]!);
    into.layer.push(layer);
    into.feature.push(feature);
  }
}

function irOf(lines: { x0: number[]; y0: number[]; x1: number[]; y1: number[]; layer: number[]; feature: number[] }): ToolpathIR {
  const count = lines.x0.length;
  const zeros = () => new Float32Array(count);
  return {
    header: {
      irSchemaVersion: 1,
      parserVersion: "test",
      source: { byteLength: 0 },
      units: "mm",
      unitsSource: "known",
      originOffset: { x: 0, y: 0, z: 0 },
      complete: true,
      dialects: [],
      warnings: [],
      capabilities: {},
    },
    segments: {
      count,
      x0: Float32Array.from(lines.x0),
      y0: Float32Array.from(lines.y0),
      z0: zeros(),
      x1: Float32Array.from(lines.x1),
      y1: Float32Array.from(lines.y1),
      z1: zeros(),
      e: new Float32Array(count).fill(0.4),
      feedrate: new Float32Array(count).fill(1200),
      kind: new Uint8Array(count).fill(MoveKind.Extrude),
      tool: new Uint16Array(count),
      layer: Uint32Array.from(lines.layer),
      feature: Uint8Array.from(lines.feature),
      object: new Uint32Array(count),
      srcByte: new Uint32Array(count),
    },
    layers: [{ z: 0.2, segStart: 0, segEnd: count }, { z: 0.4, segStart: 0, segEnd: count }],
    tools: [{ id: 0 }],
    objects: [],
    retractions: [],
    colorChanges: [],
    bounds: { min: { x: 0, y: 0, z: 0 }, max: { x: 30, y: 30, z: 0.4 } },
    boundsWithTravel: { min: { x: 0, y: 0, z: 0 }, max: { x: 30, y: 30, z: 0.4 } },
    objectBounds: { min: { x: 0, y: 0, z: 0 }, max: { x: 30, y: 30, z: 0.4 } },
    modelBounds: { min: { x: 0, y: 0, z: 0 }, max: { x: 30, y: 30, z: 0.4 } },
    sourceIndex: { byteOffsets: new Uint32Array(), segmentIndices: new Uint32Array() },
  };
}

describe("Layer 1 gaps", () => {
  it("flags a brim that sits between two islands and a gap closed only on layer 1", () => {
    const lines = { x0: [] as number[], y0: [] as number[], x1: [] as number[], y1: [] as number[], layer: [] as number[], feature: [] as number[] };
    box(0, 0, 10, 0, FeatureRole.ExternalPerimeter, lines);
    box(12, 0, 10, 0, FeatureRole.ExternalPerimeter, lines);
    lines.x0.push(11);
    lines.y0.push(4);
    lines.x1.push(11);
    lines.y1.push(6);
    lines.layer.push(0);
    lines.feature.push(FeatureRole.Brim);
    box(0, 0, 10, 1, FeatureRole.ExternalPerimeter, lines);
    box(12, 0, 10, 1, FeatureRole.ExternalPerimeter, lines);
    const report = layer1Gaps(irOf(lines));
    expect(report.brimBetweenIslands).toBeGreaterThan(0);
    expect(report.closedGaps).toBeGreaterThan(0);
    expect(report.summary).toMatch(/brim or skirt/);
  });

  it("keeps a 0.6 mm gap as two moving bodies", () => {
    const lines = { x0: [] as number[], y0: [] as number[], x1: [] as number[], y1: [] as number[], layer: [] as number[], feature: [] as number[] };
    box(0, 0, 10, 0, FeatureRole.ExternalPerimeter, lines);
    box(10.6, 0, 10, 0, FeatureRole.ExternalPerimeter, lines);
    lines.x0.push(10.3);
    lines.y0.push(4);
    lines.x1.push(10.3);
    lines.y1.push(6);
    lines.layer.push(0);
    lines.feature.push(FeatureRole.Brim);
    box(0, 0, 10, 1, FeatureRole.ExternalPerimeter, lines);
    box(12, 0, 10, 1, FeatureRole.ExternalPerimeter, lines);
    const report = layer1Gaps(irOf(lines));
    expect(report.summary).not.toMatch(/one piece/);
    expect(report.brimBetweenIslands).toBeGreaterThan(0);
  });

  it("reports open gaps when nothing fills them", () => {
    const lines = { x0: [] as number[], y0: [] as number[], x1: [] as number[], y1: [] as number[], layer: [] as number[], feature: [] as number[] };
    box(0, 0, 10, 0, FeatureRole.ExternalPerimeter, lines);
    box(12, 0, 10, 0, FeatureRole.ExternalPerimeter, lines);
    box(0, 0, 10, 1, FeatureRole.ExternalPerimeter, lines);
    box(12, 0, 10, 1, FeatureRole.ExternalPerimeter, lines);
    const report = layer1Gaps(irOf(lines));
    expect(report.brimBetweenIslands).toBe(0);
    expect(report.closedGaps).toBe(0);
    expect(report.summary).toBe("Layer 1 gaps stay open. No brim or skirt sits between the moving parts.");
  });
});
