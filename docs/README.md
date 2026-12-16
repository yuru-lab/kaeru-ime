# Docs

The design of this project, kept current. The code follows it; where they disagree, one of
them is wrong and is fixed in the same PR.

## Living docs — kept current, never deleted as "done"

| Folder | Holds |
|---|---|
| [requirements/](requirements/README.md) | who uses it, what they must be able to do, constraints, acceptance |
| [architecture/](architecture/README.md) | parts, boundaries, who owns which data, how they talk |
| [models/](models/README.md) | one state model per seam with async work, retries or a lifecycle |
| [rules/](rules/README.md) | durable contracts and doctrines, each with its reason |
| [reference/](reference/README.md) | what the system does today: routes, fields, codes, settings |

The PR that changes behaviour updates the living docs that describe it. Each design doc
ends with *Why this shape*: the grounds for its current form, each with a ref.

## Working docs — deleted when the work ships

| Folder | Holds |
|---|---|
| [plans/](plans/README.md) | a plan or an analysis for one piece of work |

## Writing

- Lead with prose; tables and diagrams support it.
- Point, don't restate: name the file that holds a value instead of copying it.
- Current only: no "previously" or "as of v2"; history is in git and the issues.
