/** Plain words for the Vision failure guard. Scores and raw backend text stay under Details. */

import { PRODUCT_NAME } from "../../brand";

export const DETECTOR_NOT_RUNNING =
  "The camera failure detector isn't running on this computer yet";

export const DETECTOR_HOWTO =
  "Install the Obico detector with Docker using the setup command, then turn the guard on again.";

export const VISION_ALERT_PLAIN = `${PRODUCT_NAME}'s camera check thinks this print may be failing.`;

export function dockerSetupCommand(dockerBridge: boolean): string {
  return dockerBridge
    ? "docker run -d --name obico-ml-api --add-host=host.docker.internal:host-gateway -p 127.0.0.1:3333:3333 ghcr.io/thespaghettidetective/obico-ml-api-cpu:release"
    : "docker run -d --name obico-ml-api --network host ghcr.io/thespaghettidetective/obico-ml-api-cpu:release";
}

/** Map known detector / vision-model errors to one plain line. Unknown text stays as-is. */
export function mapVisionError(raw: string): string {
  const text = raw.trim();
  if (!text) return text;
  if (text.includes("Couldn't reach the local Obico detector") || text === DETECTOR_NOT_RUNNING) {
    return DETECTOR_NOT_RUNNING;
  }
  if (text.includes("Obico didn't download the camera snapshot")) {
    return "The detector couldn't reach the camera snapshot. Check Docker networking under Advanced detector settings.";
  }
  if (text.includes("Obico returned an invalid detection result") || text.includes("Obico returned invalid JSON")) {
    return `The camera failure detector returned a result ${PRODUCT_NAME} couldn't read.`;
  }
  if (text.includes("Obico answered HTTP")) {
    return "The camera failure detector answered with an unexpected status.";
  }
  if (
    text.includes("Couldn't reach the local vision model") ||
    text.includes("The local vision model didn't answer") ||
    text.includes("The local vision model answered HTTP") ||
    text.includes("The local vision model returned")
  ) {
    return "The second-opinion vision model isn't answering on this computer.";
  }
  if (text.includes("camera snapshot isn't a valid JPEG")) {
    return "The printer camera didn't send a usable picture.";
  }
  if (text.includes("Couldn't serve the camera snapshot")) {
    return `${PRODUCT_NAME} couldn't share the camera snapshot with the detector.`;
  }
  return text;
}

/** True when the plain line replaced a more technical backend string. */
export function visionErrorHasDetails(raw: string): boolean {
  const plain = mapVisionError(raw);
  return plain !== raw.trim() && raw.trim() !== "";
}
