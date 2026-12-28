import { test } from "../lib/harness";
import { insertAndEdit } from "../lib/infographics";

test.use({ server: { name: "editor-infographics-c" } });
insertAndEdit(18, 27);
