import { describe, expect, it } from "vitest";
import {
  DETECTOR_NOT_RUNNING,
  VISION_ALERT_PLAIN,
  dockerSetupCommand,
  mapVisionError,
  visionErrorHasDetails,
} from "./visionCopy";

describe("visionCopy", () => {
  it("keeps the plain alert sentence stable", () => {
    expect(VISION_ALERT_PLAIN).toBe("Nyx Agent's camera check thinks this print may be failing.");
  });

  it("builds the host and Docker-bridge setup commands", () => {
    expect(dockerSetupCommand(false)).toBe(
      "docker run -d --name obico-ml-api --network host ghcr.io/thespaghettidetective/obico-ml-api-cpu:release",
    );
    expect(dockerSetupCommand(true)).toContain("--add-host=host.docker.internal:host-gateway");
    expect(dockerSetupCommand(true)).toContain("-p 127.0.0.1:3333:3333");
  });

  it("maps known detector errors to plain lines and keeps raw for Details", () => {
    const reach = "Couldn't reach the local Obico detector: Connection refused (os error 111)";
    expect(mapVisionError(reach)).toBe(DETECTOR_NOT_RUNNING);
    expect(visionErrorHasDetails(reach)).toBe(true);

    expect(mapVisionError("Obico didn't download the camera snapshot. Check the Docker network setting.")).toBe(
      "The detector couldn't reach the camera snapshot. Check Docker networking under Advanced detector settings.",
    );
    expect(mapVisionError("Obico returned an invalid detection result.")).toBe(
      "The camera failure detector returned a result Nyx Agent couldn't read.",
    );
    expect(mapVisionError("Couldn't reach the local vision model: timed out")).toBe(
      "The second-opinion vision model isn't answering on this computer.",
    );
    expect(mapVisionError("The camera snapshot isn't a valid JPEG.")).toBe(
      "The printer camera didn't send a usable picture.",
    );
  });

  it("leaves unknown plain messages alone", () => {
    expect(mapVisionError("Camera offline")).toBe("Camera offline");
    expect(visionErrorHasDetails("Camera offline")).toBe(false);
  });
});
