import { describe, expect, it } from "vitest";
import { LABEL, cleanMachine, clientName, displayName, makeLabel } from "../src/label.js";

describe("cleanMachine", () => {
  it.each([
    ["Bob's MacBook Pro", "bobs-macbook-pro"],
    ["Bob’s MacBook Pro", "bobs-macbook-pro"],
    ["José's PC", "joses-pc"],
    ["Ｆｕｌｌｗｉｄｔｈ", "fullwidth"],
    ["  lofoten  ", "lofoten"],
    ["a__b..c!!d", "a-b-c-d"],
    ["DESKTOP-4F2K9QZ", "desktop-4f2k9qz"],
    ["---", ""],
    ["Мой ноутбук", ""],
    ["我的电脑", ""],
    ["Straße 5", "strasse-5"],
    ["Bjørn Łódź", "bjorn-lodz"],
    ["", ""],
  ])("%j → %j", (name, cleaned) => {
    expect(cleanMachine(name)).toBe(cleaned);
  });
});

describe("makeLabel", () => {
  it("joins name, os and suffix", () => {
    expect(makeLabel("Bob's MacBook Pro", "macos", "k7f2")).toBe("bobs-macbook-pro-macos-k7f2");
  });

  it("drops the name when nothing of it is left", () => {
    expect(makeLabel("Мой ноутбук", "linux", "abcd")).toBe("linux-abcd");
  });

  it("fits DNS's 63 characters and never ends the name on a hyphen", () => {
    for (const os of ["linux", "macos", "windows"]) {
      for (let n = 40; n < 80; n++) {
        const machine = "ab-".repeat(30).slice(0, n);
        const label = makeLabel(machine, os, "zz77");
        expect(label.length).toBeLessThanOrEqual(63);
        expect(label).toMatch(LABEL);
        expect(label).not.toContain("--");
      }
    }
  });

  it("always makes a label the service answers for", () => {
    for (const name of ["xn--abc", "-a-", "a".repeat(300), "\u202Eevil", "x"]) {
      expect(makeLabel(name, "windows", "a2b3")).toMatch(LABEL);
    }
  });
});

describe("LABEL", () => {
  it.each(["clients", "mail", "www", "docs", "macos", "macos-abc", "macos-abc1", "a--b-macos-abcd", "-macos-abcd", "bsd-abcd", "MACOS-abcd"])(
    "refuses %j",
    (label) => expect(label).not.toMatch(LABEL),
  );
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
