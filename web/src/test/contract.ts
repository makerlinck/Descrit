// 测试工具：用 contracts/openapi.yaml 中的 schema 校验响应体与事件（JSON Schema 2020-12）。
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import Ajv2020, { type ValidateFunction } from "ajv/dist/2020";
import addFormats from "ajv-formats";
import YAML from "yaml";

const here = dirname(fileURLToPath(import.meta.url));
const specPath = resolve(here, "../../../contracts/openapi.yaml");

interface OpenApiDoc {
  paths: Record<
    string,
    Record<
      string,
      {
        responses: Record<string, { $ref?: string; content?: Record<string, { schema: unknown }> }>;
      }
    >
  >;
  components: {
    schemas: Record<string, unknown>;
    responses: Record<string, { content?: Record<string, { schema: unknown }> }>;
  };
}

/** ajv 不支持 OpenAPI 的 discriminator.mapping；oneOf 加 const 已足够区分，去掉它 */
function strip(node: unknown): unknown {
  if (Array.isArray(node)) return node.map(strip);
  if (node && typeof node === "object") {
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(node)) {
      if (k === "discriminator") continue;
      out[k] = strip(v);
    }
    return out;
  }
  return node;
}

const doc = YAML.parse(readFileSync(specPath, "utf8")) as OpenApiDoc;
const ajv = new Ajv2020({ strict: false, allErrors: true });
addFormats(ajv);
ajv.addFormat("binary", true);
ajv.addSchema({ $id: "openapi", components: strip(doc.components) });

const cache = new Map<string, ValidateFunction>();

export function schemaValidator(name: string): ValidateFunction {
  const key = `schema:${name}`;
  let v = cache.get(key);
  if (!v) {
    const fn = ajv.getSchema(`openapi#/components/schemas/${name}`);
    if (!fn) throw new Error(`unknown schema ${name}`);
    v = fn;
    cache.set(key, v);
  }
  return v;
}

function responseSchema(method: string, path: string, status: number): unknown | null {
  const op = doc.paths[path]?.[method.toLowerCase()];
  if (!op) throw new Error(`no operation ${method} ${path}`);
  let resp = op.responses[String(status)];
  if (!resp) throw new Error(`status ${status} not declared for ${method} ${path}`);
  if (resp.$ref) {
    const name = resp.$ref.split("/").pop() ?? "";
    resp = doc.components.responses[name] ?? resp;
  }
  const content = resp.content?.["application/json"];
  return content ? content.schema : null;
}

export interface ValidationResult {
  valid: boolean;
  errors: string;
}

/** 校验一个 JSON 响应：状态码必须在契约中声明，响应体必须符合对应 schema */
export function validateResponse(
  method: string,
  path: string,
  status: number,
  body: unknown,
): ValidationResult {
  const schema = responseSchema(method, path, status);
  if (schema === null)
    return { valid: body === null || body === undefined || body === "", errors: "" };
  const key = `${method} ${path} ${status}`;
  let v = cache.get(key);
  if (!v) {
    const ref = (schema as { $ref?: string }).$ref;
    v = ref ? ajv.compile({ $ref: `openapi${ref}` }) : ajv.compile(strip(schema) as object);
    cache.set(key, v);
  }
  const valid = v(body) as boolean;
  return { valid, errors: valid ? "" : ajv.errorsText(v.errors) };
}

export function validateSchema(name: string, value: unknown): ValidationResult {
  const v = schemaValidator(name);
  const valid = v(value) as boolean;
  return { valid, errors: valid ? "" : ajv.errorsText(v.errors) };
}
