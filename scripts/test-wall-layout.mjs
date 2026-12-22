import assert from "node:assert/strict";
import test from "node:test";
import { layoutWall, visibleCards } from "../src/lib/wallLayout.ts";

const size = { width: 1064, columns: 5, gap: 16, caption: 44 };
const ratios = Array.from({ length: 10000 }, (_, i) => 0.5 + (i % 7) * 0.25);
const ratio = (value) => value;

test("网格按行排列，末行不足一行时仍占用完整高度", () => {
  const wall = layoutWall(ratios.slice(0, 6), "grid", size, ratio);
  assert.equal(wall.cardWidth, 200);
  assert.equal(wall.height, 504);
  assert.deepEqual(wall.positions[5], { index: 5, left: 0, top: 260, bottom: 504 });
  assert.equal(layoutWall([], "grid", size, ratio).height, 0);
});

test("瀑布流优先放入最短列，极高的作品在中段仍然可见", () => {
  const wall = layoutWall([0.01, 1, 2, 1, 1, 1, undefined], "masonry", size, ratio);
  assert.equal(wall.positions[5].left, 2 * 216);
  assert.equal(wall.positions[5].top, 116);
  assert.equal(wall.height, 20000);
  assert.deepEqual(visibleCards(wall, 10000, 10800).map((p) => p.index), [0]);
  assert.equal(wall.positions[6].bottom, 216 + 200 / 0.75);
});

for (const layout of ["grid", "masonry"]) {
  test(`${layout} 万张作品按视口查找，无漏项、重复或重叠，追加分页不移动旧卡片`, () => {
    const wall = layoutWall(ratios, layout, size, ratio);
    const before = layoutWall(ratios.slice(0, 60), layout, size, ratio);
    assert.deepEqual(wall.positions.slice(0, 60), before.positions);
    for (const lane of wall.lanes) {
      for (let i = 1; i < lane.length; i++) assert.equal(lane[i].top, lane[i - 1].bottom + size.gap);
    }
    for (const start of [-480, 0, 5500, wall.height / 2, wall.height - 900]) {
      const end = start + 1900;
      const visible = visibleCards(wall, start, end, 3);
      assert(visible.length < 100);
      assert.deepEqual(visible, wall.positions.filter((p) => p.index === 3 || (p.bottom >= start && p.top <= end)));
    }
  });
}
