import { beforeEach, describe, expect, it, vi } from "vitest";
import { BLENDER_MISSING_NOTE } from "./detectedTools";

const transport = vi.hoisted(() => ({
  call: vi.fn(),
}));

vi.mock("../../transport", () => transport);

import { fetchBlenderStatus } from "./blenderTools";

describe("fetchBlenderStatus", () => {
  beforeEach(() => {
    transport.call.mockReset();
  });

  it("parses a blender_status payload from the runner", async () => {
    transport.call.mockResolvedValue({
      found: true,
      version: "4.3.2",
      bridge: "live",
      cleaveInstalled: false,
    });
    await expect(fetchBlenderStatus()).resolves.toEqual({
      kind: "found",
      version: "4.3.2",
      supported: true,
      bridge: "live",
      cleaveInstalled: false,
    });
    expect(transport.call).toHaveBeenCalledWith("blender_status");
  });

  it("stubs as missing when the runner command is absent", async () => {
    transport.call.mockRejectedValue("command blender_status not found");
    await expect(fetchBlenderStatus()).resolves.toEqual({
      kind: "missing",
      note: BLENDER_MISSING_NOTE,
    });
  });
});
