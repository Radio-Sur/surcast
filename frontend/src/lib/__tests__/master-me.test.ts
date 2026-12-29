import { describe, expect, it } from "vitest";
import { changeSetting, groupParameters, logarithmicValues, nearestIndex, nearestValue } from "@/lib/master-me";
import type { MasterMeParameter } from "@/types/master-me";

const parameter = (name: string, overrides?: Partial<MasterMeParameter>): MasterMeParameter => ({
  name,
  unit: "",
  min: 0,
  max: 1,
  step: 1,
  is_switch: false,
  is_logarithmic: false,
  ...overrides,
});

describe("groupParameters", () => {
  it("sorts parameters into modules, also those without a text", () => {
    const names = [
      "target",
      "in_gain",
      "gate_bypass",
      "gate_hold",
      "mscomp_low_knee",
      "mscomp_output_gain",
      "limiter_new",
    ];
    const groups = groupParameters({ version: "1", presets: [], parameters: names.map((name) => parameter(name)) });
    const found = groups.map(({ module, bypass, parameters }) => [
      module,
      bypass,
      parameters.map(({ name, band, label }) => [name, band, label]),
    ]);
    expect(found).toEqual([
      ["input", null, [["in_gain", null, "in_gain"]]],
      ["gate", "gate_bypass", [["gate_hold", null, "hold"]]],
      [
        "mscomp",
        null,
        [
          ["mscomp_low_knee", "low", "knee"],
          ["mscomp_output_gain", null, "output_gain"],
        ],
      ],
      ["limiter", null, [["limiter_new", null, null]]],
    ]);
  });
});

describe("logarithmic sliders", () => {
  it("have another round value at every step, from one end to the other", () => {
    const values = logarithmicValues(parameter("eq_highpass_freq", { min: 5, max: 1000, is_logarithmic: true }));
    expect(values.slice(0, 7)).toEqual([5, 6, 7, 8, 9, 10, 11]);
    expect(values.slice(-3)).toEqual([980, 990, 1000]);
    expect(new Set(values).size).toBe(values.length);
    expect(logarithmicValues(parameter("eq_side_freq", { min: 200, max: 5000 })).slice(-2)).toEqual([4900, 5000]);
  });

  it("show a value that is none of theirs at the nearest place", () => {
    const values = [5, 6, 100, 110, 120];
    expect([5, 100, 113, 116, 900].map((value) => values[nearestIndex(values, value)])).toEqual([
      5, 100, 110, 120, 120,
    ]);
  });
});

describe("nearestValue", () => {
  it("keeps the range and the steps of the parameter", () => {
    const attack = parameter("mscomp_low_attack", { max: 100, step: 0.1 });
    expect([12.34, 0.3, -5, 250].map((typed) => nearestValue(attack, typed))).toEqual([12.3, 0.3, 0, 100]);
    const tilt = parameter("eq_tilt_gain", { min: -6, max: 6, step: 0.5 });
    expect([-2.6, 0.2].map((typed) => nearestValue(tilt, typed))).toEqual([-2.5, 0]);
  });
});

describe("changeSetting", () => {
  it("forgets a value that is that of the preset", () => {
    const preset = { speed: 20, mono: 0 };
    const changed = changeSetting({ mono: 1 }, preset, "speed", 35);
    expect(changed).toEqual({ mono: 1, speed: 35 });
    expect(changeSetting(changed, preset, "speed", 20)).toEqual({ mono: 1 });
  });
});
