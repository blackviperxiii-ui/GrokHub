import { describe, expect, it } from "vitest";
import { outputSegments } from "./locations";

const places = (output: string) =>
  outputSegments(output).flatMap(({ text, place }) =>
    place ? [[text, place.path, place.line, ...(place.column ? [place.column] : [])]] : [],
  );

describe("outputSegments", () => {
  it.each([
    ["  --> crates/app/src/lib.rs:12:5", ["crates/app/src/lib.rs:12:5", "crates/app/src/lib.rs", 12, 5]],
    ["src/app.ts(3,14): error TS2322: no", ["src/app.ts(3,14)", "src/app.ts", 3, 14]],
    [" ❯ src/app.test.tsx:8:21", ["src/app.test.tsx:8:21", "src/app.test.tsx", 8, 21]],
    ["    at load (/home/user/my-app/a.js:4:9)", ["/home/user/my-app/a.js:4:9", "/home/user/my-app/a.js", 4, 9]],
    ["    at run (file:///home/user/a.mjs:4:9)", ["file:///home/user/a.mjs:4:9", "file:///home/user/a.mjs", 4, 9]],
    ['  File "tests/my test.py", line 7, in test', ['File "tests/my test.py", line 7', "tests/my test.py", 7]],
    ["tests/test_cart.py:31: AssertionError", ["tests/test_cart.py:31", "tests/test_cart.py", 31]],
    ["    store_test.go:19: got 1", ["store_test.go:19", "store_test.go", 19]],
    ["error in C:\\my-app\\src\\main.rs:2:1", ["C:\\my-app\\src\\main.rs:2:1", "C:\\my-app\\src\\main.rs", 2, 1]],
    ["app/(shop)/[id]/page.tsx:6", ["app/(shop)/[id]/page.tsx:6", "app/(shop)/[id]/page.tsx", 6]],
    [" --> src/my app.rs:12:5", ["src/my app.rs:12:5", "src/my app.rs", 12, 5]],
    ["src/my app.ts(3,14): error TS2322: no", ["src/my app.ts(3,14)", "src/my app.ts", 3, 14]],
    ["C:\\my project\\src\\app.ts:12:5", ["C:\\my project\\src\\app.ts:12:5", "C:\\my project\\src\\app.ts", 12, 5]],
    ["    at load (/home/user/my app/a.js:4:9)", ["/home/user/my app/a.js:4:9", "/home/user/my app/a.js", 4, 9]],
    [" ❯ Module.total src/cart.ts:5:9", ["src/cart.ts:5:9", "src/cart.ts", 5, 9]],
    ["thread 'main' panicked at src/main.rs:2:5:", ["src/main.rs:2:5", "src/main.rs", 2, 5]],
    ["src/café.ts:3", ["src/café.ts:3", "src/café.ts", 3]],
  ])("finds the place in %s", (line, expected) => {
    expect(places(line)).toEqual([expected]);
  });

  it.each([
    "http://localhost:5173/src/app.ts:12:5",
    "https://example.com/a.js:3",
    "started at 12:30:05",
    "127.0.0.1:8080",
    "webpack:///src/app.ts:3",
    "node v22.1:4",
    "src/app.ts",
    "src/app.ts:0",
    "src/app.ts:12…",
    "src/my app.ts:12:5",
    "src/my great app.ts:12:5",
    "error in C:\\my project\\src\\app.ts:12:5",
    `${"x".repeat(1000)} src/app.ts:12`,
  ])("leaves %s as text", (line) => {
    expect(outputSegments(line)).toEqual([{ text: line }]);
  });

  it("reads ESLint's lines under the file they belong to", () => {
    const output = "/home/user/my-app/src/a.ts\n  3:7  error  'x' is unused\n\n  9:1  error  no file";
    expect(places(output)).toEqual([["3:7", "/home/user/my-app/src/a.ts", 3, 7]]);
  });

  it("keeps every character of the output, and links at most 200 places", () => {
    const output = Array.from({ length: 300 }, (_, n) => `at src/a.ts:${n + 1}:2 y`).join("\r\n");
    const segments = outputSegments(output);
    expect(segments.map((s) => s.text).join("")).toBe(output);
    expect(segments.filter((s) => s.place)).toHaveLength(200);
  });
});
