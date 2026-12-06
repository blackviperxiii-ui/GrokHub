import { Agentation } from "agentation";
import { PRODUCT_NAME } from "./brand";

/** Dev/debug-only visual UI feedback toolbar (never imported in release builds). */
export default function DevOverlay() {
  return <Agentation appName={PRODUCT_NAME} />;
}
