import { describe, expect, it } from "vitest";
import { LABEL, clientName, displayName, makeLabel, randomSuffix } from "../src/label.js";

describe("makeLabel", () => {
  it("is the prefix and the suffix, nothing of the machine", () => {
    expect(makeLabel("k7f2x9qdm3ha")).toBe("client-k7f2x9qdm3ha");
  });

  it("always makes a label the service answers for", () => {
    const seen = new Set();
    for (let n = 0; n < 200; n++) {
      const label = makeLabel(randomSuffix());
      expect(label).toMatch(LABEL);
      seen.add(label);
    }
    expect(seen.size).toBe(200);
  });
});

describe("LABEL", () => {
  it.each([
    "clients",
    "mail",
    "www",
    "docs",
    "client",
    "client-",
    "client-k7f2x9qdm3h",
    "client-k7f2x9qdm3hab",
    "client-K7F2X9QDM3HA",
    "client-k7f2x9qdm3h1",
    "lofoten-linux-her4",
    "linux-abcd",
    "bobs-macbook-pro-macos-k7f2",
  ])("refuses %j", (label) => expect(label).not.toMatch(LABEL));
});

describe("displayName", () => {
  it("keeps the name as typed", () => {
    expect(displayName("Bob's MacBook Pro")).toBe("Bob's MacBook Pro");
    expect(displayName("我的电脑")).toBe("我的电脑");
  });

  it("drops control and bidi characters and squeezes whitespace", () => {
    expect(displayName("evil\u202Etxt.exe")).toBe("eviltxt.exe");
    expect(displayName(" a\n\tb\u0000c  ")).toBe("a b c");
  });

  it("keeps at most 64 characters", () => {
    expect([...displayName("é".repeat(100))]).toHaveLength(64);
  });

  it("names the client", () => {
    expect(clientName("Bob's MacBook Pro", "macos")).toBe("Narwhal · Bob's MacBook Pro (macOS)");
    expect(clientName("", "windows")).toBe("Narwhal (Windows)");
  });
});
