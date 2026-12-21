import { act, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { useMinWidth } from "./useMinWidth";

function Probe({ px }: { px: number }) {
  const wide = useMinWidth(px);
  return <p data-testid="wide">{wide ? "wide" : "narrow"}</p>;
}

describe("useMinWidth", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    window.innerWidth = 1024;
  });

  it("re-reads the live width on window resize when matchMedia does not fire change", () => {
    window.innerWidth = 1200;
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: false,
      media: query,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => false,
      onchange: null,
    }));

    render(<Probe px={900} />);
    expect(screen.getByTestId("wide")).toHaveTextContent("wide");

    act(() => {
      window.innerWidth = 700;
      window.dispatchEvent(new Event("resize"));
    });
    expect(screen.getByTestId("wide")).toHaveTextContent("narrow");

    act(() => {
      window.innerWidth = 1280;
      window.dispatchEvent(new Event("resize"));
    });
    expect(screen.getByTestId("wide")).toHaveTextContent("wide");
  });
});
