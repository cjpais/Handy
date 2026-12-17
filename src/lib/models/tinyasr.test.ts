import assert from "node:assert/strict";
import { makeGrading } from "./grading";
import { tinyAsrGrades } from "./tinyasr";

const pack = (name: string) =>
  tinyAsrGrades({
    id: `tinyasr-${name}`,
    source: {
      Url: { url: `https://example.org/${name}.tzf.gz`, sha256: null },
    },
    supported_languages: name.split("-"),
  });

const grading = makeGrading(["ru", "en"], "cpu", []);
const model = pack("en-ru-uk");
assert.equal(grading.grade(model, "ru").label, "B+");
assert.equal(grading.grade(model, "en").label, "B");
assert.equal(grading.grade(model, "de").label, "—");
assert.equal(grading.wait(model), undefined);

// English was measured only on the EN-RU-UK pack.
assert.equal(grading.grade(pack("en-es-it-pt"), "en").label, "?");
