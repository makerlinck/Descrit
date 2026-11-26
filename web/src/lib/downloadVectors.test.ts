// 下载文件名的共用测试向量（与后端 crates/descrit-domain/src/download.rs 的 download_vectors 逐条一致，
// 编号 dl-01 … dl-54 不变；后端新增向量时用新编号，这里同样镜像）。asset_id 为 `ab` × 32，前 12 位 `abababababab`。
import { describe, expect, it } from "vitest";
import type { AssetMime } from "../api/types";
import { downloadFileName } from "./dragDrop";

const ASSET = "ab".repeat(32);
const prefix = "abababababab";
const Png: AssetMime = "image/png";
const Jpeg: AssetMime = "image/jpeg";
const Webp: AssetMime = "image/webp";

type Vector = [id: string, title: string, media: AssetMime, want: string];

const VECTORS: Vector[] = [
  // 中文标题
  ["dl-01", "雨夜街景", Png, "雨夜街景.png"],
  // ASCII
  ["dl-02", "img_0001", Jpeg, "img_0001.jpg"],
  // 非法字符与 C0 控制字符换成 _，去掉首尾空白
  ["dl-03", ' a/b\\c:d*e?f"g<h>i|j\u0001 ', Webp, "a_b_c_d_e_f_g_h_i_j_.webp"],
  // C1 控制字符（U+0085、U+009F）同样是 Cc
  ["dl-04", "a\u0085b\u009f", Png, "a_b_.png"],
  // 换行与制表符是 Cc：先换成 _，不会被当作空白去掉
  ["dl-05", "line1\nline2\t", Png, "line1_line2_.png"],
  // 末尾的点
  ["dl-06", "name...", Png, "name.png"],
  // 末尾的点与空白交替
  ["dl-07", "name. . .", Png, "name.png"],
  // 开头的点保留
  ["dl-08", ".hidden", Png, ".hidden.png"],
  // 中间的点保留
  ["dl-09", "a.b.c", Png, "a.b.c.png"],
  // 已以扩展名结尾
  ["dl-10", "photo.jpg", Jpeg, "photo.jpg"],
  // 扩展名大小写不同
  ["dl-11", "photo.JPG", Jpeg, "photo.JPG"],
  // 扩展名大小写混合
  ["dl-12", "Scan.WebP", Webp, "Scan.WebP"],
  // 以别的扩展名结尾
  ["dl-13", "photo.png", Jpeg, "photo.png.jpg"],
  // jpeg 另外接受 .jpeg
  ["dl-14", "photo.jpeg", Jpeg, "photo.jpeg"],
  // 没有点的同名后缀
  ["dl-15", "photojpg", Jpeg, "photojpg.jpg"],
  // 只有扩展名
  ["dl-16", ".png", Png, ".png"],
  // 300 字节的中文截断到 200 字节以内（66 个字，198 字节）
  ["dl-17", "字".repeat(100), Png, `${"字".repeat(66)}.png`],
  // 第 200 字节落在「字」的中间时退到字符边界
  ["dl-18", `${"a".repeat(199)}字`, Png, `${"a".repeat(199)}.png`],
  // 空标题：asset_id 的前 12 位
  ["dl-19", "", Png, `${prefix}.png`],
  // 只有空白与点
  ["dl-20", " ... ", Png, `${prefix}.png`],
  // 只有非法字符时不为空
  ["dl-21", "///", Png, "___.png"],
  // 全角空格是 White_Space
  ["dl-22", "　标题　", Jpeg, "标题.jpg"],
  // emoji
  ["dl-23", "猫🐱", Png, "猫🐱.png"],
  // 截断后末尾是空白：再去一次
  ["dl-24", `${"a".repeat(199)} x`, Png, `${"a".repeat(199)}.png`],
  // 截断后末尾是点：再去一次
  ["dl-25", `${"a".repeat(199)}.x`, Png, `${"a".repeat(199)}.png`],
  // 点与空白交替两次以上（前端原来各去两遍时为「a .png」）
  ["dl-26", "a . .", Png, "a.png"],
  // U+0085（NEL）既是 Cc 又是 White_Space：第 1 步先换成 _，不会被去掉
  ["dl-27", "\u0085title\u0085", Png, "_title_.png"],
  // U+FEFF 不是空白（JS 的 trim 会去掉它）
  ["dl-28", "﻿title﻿", Png, "﻿title﻿.png"],
  // Windows 保留名
  ["dl-29", "CON", Png, "_CON.png"],
  // 第一个点之前的部分是保留名（不区分大小写）
  ["dl-30", "con.backup", Png, "_con.backup.png"],
  // 保留名带着本来的扩展名
  ["dl-31", "com1.jpg", Jpeg, "_com1.jpg"],
  // LPT9
  ["dl-32", "lpt9", Webp, "_lpt9.webp"],
  // 去掉首尾空白与末尾的点之后才判断保留名
  ["dl-33", " nul. ", Png, "_nul.png"],
  // 多个点：只看第一个点之前
  ["dl-34", "Aux.tar.gz", Png, "_Aux.tar.gz.png"],
  // COM0 是保留名（契约 `ae4426f`；此前的契约不含它，这一项的结果随之改变）
  ["dl-35", "COM0", Png, "_COM0.png"],
  // 不是保留名：CONSOLE、点之前不只是保留名
  ["dl-36", "CONSOLE", Png, "CONSOLE.png"],
  ["dl-37", "my.con", Png, "my.con.png"],
  // .jpeg 的大写
  ["dl-38", "photo.JPEG", Jpeg, "photo.JPEG"],
  // .jpeg 只对 jpeg 生效
  ["dl-39", "photo.jpeg", Png, "photo.jpeg.png"],
  // 正好 200 字节的多字节字符（50 个 4 字节的 emoji）不截断
  ["dl-40", "🐱".repeat(50), Png, `${"🐱".repeat(50)}.png`],
  // 201 字节：最后一个 4 字节字符跨过第 200 字节，整个去掉（197 字节）
  ["dl-41", `a${"🐱".repeat(50)}`, Png, `a${"🐱".repeat(49)}.png`],
  // 2 字节字符正好到 200 字节、之后还有字符
  ["dl-42", `${"字".repeat(66)}éx`, Png, `${"字".repeat(66)}é.png`],
  // 其它 White_Space（NBSP、EM SPACE）去掉；U+200B 不是 White_Space，保留
  ["dl-43", "  x​ ", Png, "x​.png"],
  // 截断之后才判断保留名；保留名前加的 _ 不受 200 字节限制
  ["dl-44", `CON.${"a".repeat(300)}`, Png, `_CON.${"a".repeat(196)}.png`],
  // 第一个点之前的部分去掉末尾空白后再比较；原名中的空白保留
  ["dl-45", "CON .txt", Png, "_CON .txt.png"],
  // COM0 / LPT0 不区分大小写
  ["dl-46", "com0", Png, "_com0.png"],
  // 上标数字 ¹ ² ³ 的 COM、LPT
  ["dl-47", "LPT\u00b9", Png, "_LPT\u00b9.png"],
  ["dl-48", "Lpt\u00b2.x", Png, "_Lpt\u00b2.x.png"],
  ["dl-49", "COM\u00b3", Png, "_COM\u00b3.png"],
  // 不是保留名：上标 4（U+2074）、两位数
  ["dl-50", "COM\u2074", Png, "COM\u2074.png"],
  ["dl-51", "COM10", Png, "COM10.png"],
  // 点之前的其它 White_Space 同样去掉（U+3000）；U+FEFF 不是空白，不去掉（JS 的 trimEnd 会去掉它）
  ["dl-52", "PRN\u3000.txt", Png, "_PRN\u3000.txt.png"],
  ["dl-53", "AUX\ufeff.txt", Png, "AUX\ufeff.txt.png"],
  // Tab 既是 Cc 又是 White_Space：第 1 步先换成 _，第 5 步看到的是 `NUL_`，不是保留名
  ["dl-54", "NUL\t.txt", Png, "NUL_.txt.png"],
];

describe("下载文件名的共用向量（dl-01 … dl-54）", () => {
  it("编号唯一、共 54 条", () => {
    expect(new Set(VECTORS.map(([id]) => id)).size).toBe(VECTORS.length);
    expect(VECTORS).toHaveLength(54);
  });

  it.each(VECTORS)("%s", (_id, title, media, want) => {
    expect(downloadFileName(title, media, ASSET)).toBe(want);
  });
});
