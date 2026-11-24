# 04 · 派生与版本控制

派生用来确认图片的父子关系和派生方法，并让子图尽量继承父图的标注，而不是从头再标一遍。

## 1. 原则

- 资源不可变，派生边也不可变（I5）；
- 每条派生边记录操作、参数（以父图坐标表达）、工具及其版本，以及几何变换；
- "调整裁剪框"会生成新的子资源，归入同一个槽位，槽位的"当前"指针随之移动；
- 子图基准尽可能由父基准变换、再经删除得到，与编译器使用同一套删除逻辑。

## 2. 操作

| 操作 | 类别 | 变换 | 基准继承方式 | 继承后状态 |
| --- | --- | --- | --- | --- |
| `convert` | 语义不变，画质可能变化 | 恒等 | 复制；画质类词条不继承（见 §2.1） | 与父相同 |
| `resize` | 语义不变，画质可能变化 | 缩放 | 复制，bbox 缩放；画质类词条不继承 | 与父相同 |
| `flip_h` / `flip_v` | 几何 | 镜像 | bbox 镜像；镜像词条对互换；无镜像对的方向性词条删除；NL 删去方向性描述 | `derived` |
| `rotate`（90/180/270） | 几何 | 旋转 | bbox 旋转；方向性词条与描述删除 | `derived` |
| `crop` | 几何 | 平移，并更新参考尺寸 | 见 §4 | `derived` |
| `pad` | 几何 | 平移 | 复制，bbox 平移；`border` 条目需重新判定 | `derived` |
| `content_edit` | 内容变化 | 无 | 由用户选择：清空，或复制为 `draft` | `empty` / `draft` |

### 2.1 语义不变类（resize / convert）

缩放和格式转换不改变画面内容的语义，但会改变画质：有损重编码会引入压缩伪影，缩小会丢失细节，放大会变模糊。因此：

- 子图继承父图的审核状态，以及词条、NL、区域条目（bbox 按比例缩放）；
- **带 `quality` 特征的画质类词条不继承**，例如 `blurry`、`jpeg_artifacts`、`lowres`、`film_grain`。它们在子图上被删除，同时开一个 `quality_recheck` issue，由人决定是否需要重新加上；
- 如果 NL 中出现了这些词条的表面形式，就用编译器的 NL 删除步骤（03 §4）去掉。因为这一步是自动改写权威文本，所以子图状态降为 `derived`；
- 度量（美学分、清晰度、感知哈希等）不继承，对子图重新计算；
- `params_json` 必须记录影响画质的参数：目标格式、编码质量、缩放倍率、重采样算法。

`content_edit` 包括外部编辑器修改、重绘、AI 放大等。AI 放大可能凭空补出细节，改变的不只是画质，所以不属于语义不变类。

语义不变类的子图与父图状态保持一致：父基准每次修订后，子图都按上面的规则自动重新继承。

## 3. 表结构

```sql
CREATE TABLE derivations (
  derivation_id    TEXT PRIMARY KEY,
  parent_id        TEXT NOT NULL REFERENCES assets(asset_id),
  child_id         TEXT NOT NULL REFERENCES assets(asset_id),
  op               TEXT NOT NULL CHECK (op IN
                   ('convert','resize','flip_h','flip_v','rotate','crop','pad','content_edit')),
  params_json      TEXT NOT NULL,         -- 以父图 abs_centralized 坐标表达，例如 crop 的框
  transform        TEXT,                  -- JSON 3×3 仿射矩阵（父坐标 → 子坐标）；content_edit 为 NULL
  tool             TEXT NOT NULL,         -- 'descrit-core@0.3.1' / 外部工具名与版本
  recipe_hash      TEXT NOT NULL UNIQUE,  -- sha256(parent_id, op, 规范化 params, tool)
  slot             TEXT,                  -- 用途槽位，如 'face_crop'
  parent_revision  INTEGER,               -- 派生时父基准的修订
  created_at       TEXT NOT NULL,
  CHECK (parent_id <> child_id)
);

CREATE TABLE slot_heads (                 -- 版本组的"当前"指针
  parent_id  TEXT NOT NULL REFERENCES assets(asset_id),
  slot       TEXT NOT NULL,
  child_id   TEXT NOT NULL REFERENCES assets(asset_id),
  updated_at TEXT NOT NULL,
  PRIMARY KEY (parent_id, slot)
);
```

- **配方复用**：配方相同（`recipe_hash` 一致）时直接复用已有的子资源，不重复生成；
- **内容去重**：输出像素恰好与已有资源完全相同时，子资源会被识别为同一个 `asset_id`，只新增一条边；
- **防环**：写入派生边前检查子资源是否是父资源的祖先。

## 4. 裁剪继承

```text
输入：父基准（parent_revision）、裁剪框 C（父坐标）、keep_threshold（默认 0.5）

1. 区域条目
   对每个 item：vis = area(item ∩ C) / area(item)
     vis ≥ keep_threshold → 保留，bbox 先裁剪到 C，再变换到子图坐标
     否则                → 删除，加入 D.items
   style 条目保留；border 条目按新边缘重新判定，不再成立的删除

2. 词条
   - 只关联在被删条目上的词条 → 删除
   - 带 framing 特征的构图词条（full_body、upper_body、cowboy_shot……）→ 删除
   - 没有关联任何条目的词条 → 保留，但列为"待确认词条"，随子图进入审核

3. NL
   以 D.items 的文本和被删词条的表面形式作为删除集，
   调用编译器的 NL 删除步骤（03 §4），并执行同样的检查（03 §5）

4. 结果
   子基准 state = derived，action = derive，记录 parent_revision
```

这套逻辑的效果取决于 Grounding 的覆盖程度：词条关联到条目越完整，裁剪继承就越确定。没有关联的词条只能留给人来判断。

## 5. 变换链与坐标换算

- 每条几何边存一个 3×3 仿射矩阵，坐标系为父图的 `abs_centralized`；
- 原图 → 缩放 → 裁剪这样的链路，把路径上的矩阵依次相乘，就能把 bbox 换算到任意祖先或后代的坐标系；
- bbox 换算方法：变换 4 个角点后取外接矩形。由于只支持 90° 倍数的旋转，结果是精确的；
- 选用中心原点坐标系的好处：镜像只需把 x 取反，旋转也围绕原点进行。

## 6. 父基准更新后的传播

| 子图状态 | 父基准产生新修订后 |
| --- | --- |
| 语义不变类（convert / resize） | 按 §2.1 自动重新继承，状态与父相同；如果 NL 被自动删改，则为 `derived` |
| `derived`（未审） | 自动重新派生：基于新的父修订重算，子修订 +1，action = rederive |
| `sampled` / `verified` | 不修改；开 `parent_updated` issue，展示父修订的 diff，由用户选择"重新派生"或"保持现状" |
| `content_edit` 生成的子图 | 不处理，与父基准之间没有继承关系 |

## 7. 版本语义

- 同一父资源、同一 `slot` 下的所有子资源构成一个版本组；`slot_heads` 指向当前版本；
- 旧版本仍然是正常的资源，可以单独移入回收站；
- 手动集合和快照**锁定具体的 `child_id`**，槽位指针移动不影响已冻结的快照；
- 智能集合可以选择"跟随槽位当前版本"；
- 单图视图的查看模式展示血缘树（07 S2）：从根资源开始，标出每条边的操作、参数、槽位，以及哪个版本是当前版本。
