import { Ajv2020 } from "ajv/dist/2020.js";
import addFormats from "ajv-formats";
import type { ValidateFunction } from "ajv";
import { isRecord } from "../types.js";

let engine: Ajv2020 | undefined;
function validator(): Ajv2020 {
  if (engine === undefined) {
    engine = new Ajv2020({
      strict: false,
      validateFormats: true,
      allErrors: false,
      addUsedSchema: false,
    });
    addFormats.default(engine);
  }
  return engine;
}

/** Application-defined schemas are checked locally, with no remote reference loading. */
export function validApplicationSchema(schema: unknown): schema is Record<string, unknown> {
  if (!isRecord(schema)) return false;
  try {
    return schema["$async"] !== true && validator().validateSchema(schema) === true;
  } catch {
    return false;
  }
}

export function compileApplicationSchema(
  schema: Record<string, unknown>,
): ValidateFunction<unknown> {
  if (!validApplicationSchema(schema)) throw new TypeError("Invalid application schema");
  return validator().compile<unknown>(schema);
}
