// node --test plugins/draft/tests/dxf.test.mjs
// 测试直接加载发布页面里的解析器，替身只记录交给 Canvas 的路径，不需要安装浏览器。
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {test} from "node:test";
import {runInNewContext} from "node:vm";

class Path2D {
  calls = [];
  lineTo(...args) { this.calls.push(["line",...args]); }
  moveTo(...args) { this.calls.push(["move",...args]); }
  closePath() { this.calls.push(["close"]); }
  arc(...args) { this.calls.push(["arc",...args]); }
}
const html = readFileSync(new URL("../index.html",import.meta.url),"utf8");
const source = html.split('<script id="geometry">')[1].split("</script>")[0];
const {Dxf, camera} = runInNewContext(source+"\n({Dxf,camera})",{TextDecoder,Path2D});

function read(...entities) {
  const raw = [0,"SECTION",2,"ENTITIES",...entities.flat(),0,"ENDSEC",0,"EOF"].join("\r\n");
  const bytes = new TextEncoder().encode(raw);
  const reader = new Dxf();
  // 故意把中文名、CRLF 和值拆到不同的数据块里。
  for (let i=0;i<bytes.length;i++) reader.append(bytes.subarray(i,i+1),i+1 === bytes.length);
  return reader.finish();
}

test("保留图层、闭合标志与大坐标中的局部细节", () => {
  const sheet = read(
    [0,"LINE",8,"墙",10,1e7,20,1e7,11,1e7+.125,21,1e7+8],
    [0,"CIRCLE",8,"孔",10,1e7,20,1e7,40,3],
    [0,"LWPOLYLINE",8,"墙",90,3,70,1,10,0,20,0,10,1,20,0,10,1,20,1]
  );
  assert.equal(sheet.total,3);
  assert.equal(sheet.skipped,0);
  assert.equal(sheet.layers.size,2);
  const wall = sheet.layers.get("墙");
  assert.equal(wall.count,2);
  assert.deepEqual(wall.path.calls[1],["line",.125,8]);
  assert.deepEqual(wall.path.calls.at(-1),["close"]);
  assert.equal(sheet.maxY,8);
});

test("跨越零度的圆弧只计算弧段的实际范围", () => {
  const sheet = read([0,"ARC",10,24,20,34,40,8,50,300,51,60]);
  assert.equal(sheet.total,1);
  assert.equal(sheet.maxX,8);
  assert.ok(Math.abs(sheet.minX-4) < 1e-8);
  assert.ok(Math.abs(sheet.maxY-4*Math.sqrt(3)) < 1e-8);
});

test("不支持或损坏的单个实体不影响后续有效内容", () => {
  const sheet = read(
    [0,"LWPOLYLINE",90,2,10,0,20,0,42,1,10,5,20,0],
    [0,"CIRCLE",10,3,20,4,40,-10],
    [0,"LINE",10,"NaN",20,0,11,2,21,3],
    [0,"LINE",67,1,10,0,20,0,11,2,21,3],
    [0,"INSERT",2,"Unknown"],
    [0,"LINE",10,0,20,0,11,2,21,3]
  );
  assert.equal(sheet.skipped,5);
  assert.equal(sheet.total,1);
});

test("拒绝二进制、截断和超过图层上限的文件", () => {
  for (const raw of ["AutoCAD Binary DXF\0","0\nSECTION\n2\nENTITIES\n0\nLINE"]) {
    const reader = new Dxf();
    assert.throws(() => {reader.append(new TextEncoder().encode(raw),true);reader.finish();}, /invalid/);
  }
  const layers = Array.from({length:257},(_,n) => [0,"LINE",8,n,10,0,20,0,11,2,21,3]);
  assert.throws(() => read(...layers),/large/);
  assert.equal(camera().layers.size,5);
});
