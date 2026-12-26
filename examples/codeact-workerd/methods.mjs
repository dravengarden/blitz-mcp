import { readMethod } from "blitz-mcp/codeact/portable";
import { z } from "zod";

const notes = [
  { id: "n1", words: 120 },
  { id: "n2", words: 45 },
];
export const methods = {
  list: readMethod({
    effect: "read",
    summary: "List notes",
    input: z.object({}),
    output: z.array(z.object({ id: z.string(), words: z.number() })),
    example: "return (await sdk.notes.list()).length",
    handler: () => notes,
  }),
};
