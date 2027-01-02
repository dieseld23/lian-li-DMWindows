import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import ts from "typescript";

const source = await readFile(new URL("../src/components/rgb/effectColors.ts", import.meta.url), "utf8");
const javascript = ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ES2022 } }).outputText;
const { colorsForEffect, nextColor } = await import(`data:text/javascript;base64,${Buffer.from(javascript).toString("base64")}`);

const white = [255, 255, 255];
const teal = [0, 128, 128];
const effect = (mode, min_colors, max_colors, per_fan_colors = false) => ({ mode, min_colors, max_colors, per_fan_colors });
const distinct = (colors) => new Set(colors.map(String)).size === colors.length;

for (const [current, parameters, count] of [
  [[white], effect("Runway", 2, 2), 2],
  [[white], effect("CoverCycle", 1, 4), 4],
  [[white, white, white], effect("ColorCycle", 3, 3), 3],
  [[], effect("Disco", 4, 4), 4],
  [[white], effect("Wave", 1, 6), 6],
]) {
  const colors = colorsForEffect(current, parameters);
  assert.equal(colors.length, count, parameters.mode);
  assert.ok(distinct(colors), `${parameters.mode} opens with equal colors`);
  assert.ok(!colors.some((color) => String(color) === String(white)), parameters.mode);
}

const padded = colorsForEffect([teal], effect("MeteorShower", 4, 4));
assert.deepEqual(padded[0], teal);
assert.ok(padded.length === 4 && distinct(padded));
assert.deepEqual(colorsForEffect([teal], effect("CoverCycle", 1, 4)), [teal]);
assert.deepEqual(colorsForEffect([teal, white, teal], effect("Runway", 2, 2)), [teal, white]);

assert.deepEqual(colorsForEffect([white], effect("Static", 1, 2)), [white]);
assert.deepEqual(colorsForEffect([white], effect("Static", 3, 3, true)), [white, white, white]);
assert.deepEqual(colorsForEffect([teal], effect("Meteor", 1, 1)), [teal]);
assert.deepEqual(colorsForEffect([], effect("Breathing", 1, 1)), [white]);
assert.deepEqual(colorsForEffect([teal], effect("Rainbow", 0, 0)), []);
assert.deepEqual(colorsForEffect([teal], undefined), []);

const original = [teal];
colorsForEffect(original, effect("CoverCycle", 1, 4))[0][0] = 9;
assert.deepEqual(original, [[0, 128, 128]]);

const six = [];
while (six.length < 6) six.push(nextColor(six));
assert.ok(distinct(six));
assert.equal(nextColor(six).length, 3);
console.log("Effect colors open distinct, keep chosen colors and leave solid effects alone");
