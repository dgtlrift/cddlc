# backend-schema

The JSON side of a CDDL schema, as a schema for other tools (dgtlrift/cddlc#117):

- **`--lang json-schema`**: `<module>.schema.json`, JSON Schema draft 2020-12, with a `$defs`
  entry per type (its CDDL name) and the root type as the schema itself.
- **`--lang zod`**: `<module>-zod/`, a TypeScript package: `src/<module>.ts` with a Zod schema
  and an inferred type per type, and `tests/samples.test.ts`, which parses sample values of each
  type (`npm install && npm run build && npm test`).

```ts
import { SensorReading } from "./src/iot_sensor.js";
const reading = SensorReading.parse(JSON.parse(text)); // throws a ZodError when it doesn't fit
```

## Mapping

| CDDL | JSON Schema | Zod |
|---|---|---|
| `uint` / `int` | `integer` (`minimum: 0`) | `z.number().int()` (`.nonnegative()`) |
| floats | `number` | `z.number()` |
| `tstr` / `bstr` | `string` / base64url `string` | `z.string()` / `.regex(base64url)` |
| map | `object`, `required`, `additionalProperties` | `z.object({...}).strict()` / `.catchall(...)` |
| record | `array` with `prefixItems` | `z.tuple([...])` (a union of lengths for optional members) |
| choice of literals | `enum` | `z.enum([...])` / union of `z.literal` |
| other choice | `anyOf` | `z.union([...])` |
| `T / null` | `anyOf: [T, null]` | `T.nullable()` |
| array | `array`, `items` | `z.array(...)` |
| table | `object`, `additionalProperties` | `z.record(...)` |
| tag | its content | its content |
| `.size`, ranges, `.eq`, `.ne`, `.regexp`, `.default` | `minLength`, `minimum`, `const`, `not`, `pattern`, `default` | `.min`, `.gte`, `z.literal`, `.refine`, `.regex` |

A recursive type is a `$ref` to itself in JSON Schema, and `z.lazy` in Zod (typed
`z.ZodTypeAny`, as TypeScript can't infer it). A map with integer-keyed other entries has no JSON
form and is refused, as the JSON backends refuse it (dgtlrift/cddlc#136).

## Testing

`tests/json_schema_samples.rs` generates the JSON Schema of every reference and published schema
and checks every sample value `cddlc validate` accepts against it with the `jsonschema` crate.
`backend-buildtest`'s `test_build_zod` builds and runs the Zod package of every reference schema.
