import { describe, expect, it } from "vitest";
import { errorText } from "./errorText";

describe("errorText", () => {
  it("extracts a plain sentence from Error objects and strips stack traces", () => {
    expect(errorText(new Error("Connection refused."))).toBe("Connection refused.");

    const withStack = new Error(
      "Could not reach the hub.\n    at connect (src/api.ts:42:9)\n    at async main (src/App.tsx:10:5)",
    );
    expect(errorText(withStack)).toBe("Could not reach the hub.");

    const inlineStack = new Error("Save failed at saveFile (src/pcFiles.ts:88:12)");
    expect(errorText(inlineStack)).toBe("Save failed");

    const withCause = new Error("", { cause: new Error("Disk is full.") });
    expect(errorText(withCause)).toBe("Disk is full.");

    expect(errorText(new Error(""))).toBe("Something went wrong. Please try again.");
  });

  it("handles Tauri invoke errors (structured objects and JSON strings)", () => {
    expect(errorText({ message: "Permission denied." })).toBe("Permission denied.");
    expect(errorText({ error: "Bridge service is stopped." })).toBe("Bridge service is stopped.");
    expect(errorText({ code: "E_TIMEOUT", detail: "Hub did not answer in time." })).toBe(
      "Hub did not answer in time.",
    );
    expect(errorText({ error: { message: "InvokeError: Port 8081 is already in use." } })).toBe(
      "Port 8081 is already in use.",
    );
    expect(errorText('{"message":"Border router offline."}')).toBe("Border router offline.");
    expect(errorText('{"error":"TauriError: Keychain locked."}')).toBe("Keychain locked.");
  });

  it("handles plain strings and strips technical error prefixes or Rust backtraces", () => {
    expect(errorText("That folder could not be opened.")).toBe("That folder could not be opened.");
    expect(errorText("Catalog unreadable")).toBe("Catalog unreadable");
    expect(errorText("tauriError: pairing code expired.")).toBe("pairing code expired.");
    expect(errorText("Error: TauriError: Model file is missing.")).toBe("Model file is missing.");
    expect(errorText("Error: invoke failed: Model file is missing.")).toBe("Model file is missing.");
    expect(
      errorText(
        "Failed to start OTBR\nstack backtrace:\n   0: rust_begin_unwind\n   1: core::panicking::panic",
      ),
    ).toBe("Failed to start OTBR");
  });

  it("never outputs [object Object] or stack traces for unknown values", () => {
    const empty = {};
    const nullProto = Object.create(null) as Record<string, unknown>;
    const circular: Record<string, unknown> = {};
    circular.self = circular;

    expect(errorText(empty)).toBe("Something went wrong. Please try again.");
    expect(errorText(nullProto)).toBe("Something went wrong. Please try again.");
    expect(errorText(circular)).toBe("Something went wrong. Please try again.");
    expect(errorText("[object Object]")).toBe("Something went wrong. Please try again.");
    expect(errorText("Request failed: [object Object]")).toBe("Request failed");
    expect(errorText(null)).toBe("Something went wrong. Please try again.");
    expect(errorText(undefined)).toBe("Something went wrong. Please try again.");
    expect(errorText(500)).toBe("Something went wrong. Please try again.");
    expect(errorText(false)).toBe("Something went wrong. Please try again.");
    expect(errorText(null, "Couldn't load settings.")).toBe("Couldn't load settings.");
  });
});
