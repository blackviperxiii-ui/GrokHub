import { call } from "../../transport";
import { blenderStatusUnavailable, parseBlenderStatus, type DetectedBlender } from "./detectedTools";

export async function fetchBlenderStatus(): Promise<DetectedBlender> {
  try {
    const raw = await call<unknown>("blender_status");
    return parseBlenderStatus(raw);
  } catch (err) {
    return blenderStatusUnavailable(err);
  }
}
