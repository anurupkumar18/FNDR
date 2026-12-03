# Frozen public API outputs

All 127 successful calls matched the full parsed object below for their fixture. These are synthetic model outputs, not ground truth. The ledger records their hashes and the input and prompt hashes.

## small-shapes.png

```text
ImageSemanticInsight { summary_short: "Three colored shapes on a light background", summary_detailed: "The image contains three distinct vertical rectangles, two red and one blue, arranged in a row against a light gray background. The shapes are simple geometric forms with no visible text or context.", scene_type: "abstract", setting: Some("digital"), activity_type: Some("visual analysis"), user_intent: Some("analyze image content"), visible_objects: ["rectangle", "red rectangle", "blue rectangle"], people_roles: [], entities: ["geometric shapes", "color", "digital art", "rectangle", "red rectangle", "blue rectangle"], actions: [], topics: ["geometric shapes", "color", "digital art"], search_aliases: ["three rectangles", "red and blue shapes", "vertical forms"], confidence: 0.8, model_id: "qwen3-vl-2b" }
```

## desktop-review.png

```text
ImageSemanticInsight { summary_short: "A release review for R17 is blocked pending a dependency review.", summary_detailed: "The image shows a release review interface for Release R17, owned by Mira. The status is 'Blocked' because a dependency review is pending. The next review is scheduled for Tuesday at 10:00, and a release checklist has been drafted. The scene appears to be a digital workspace or project management tool.", scene_type: "release review", setting: Some("digital interface"), activity_type: Some("review"), user_intent: Some("check release status and schedule"), visible_objects: ["release review interface", "text", "status bar"], people_roles: ["owner"], entities: ["release", "R17", "security review", "dependency review", "project management", "release review interface", "text", "status bar"], actions: ["review release status", "draft checklist"], topics: ["release", "R17", "security review", "dependency review", "project management"], search_aliases: ["release R17", "review status", "blocked release", "dependency review pending", "release checklist"], confidence: 0.9, model_id: "qwen3-vl-2b" }
```

## dense-table.png

```text
ImageSemanticInsight { summary_short: "A table showing latency evaluation results for 12 tests, with baseline and candidate times, and one test pending.", summary_detailed: "The image displays a table titled 'Latency evaluation - 12 recorded tests' with columns for Test, Baseline (ms), Candidate (ms), and State. All tests except Test 12 are complete, while Test 12 is pending. The data shows a decreasing trend in latency from Test 01 to Test 12, with the baseline values increasing and the candidate values decreasing. The table includes a note at the bottom summarizing Test 01 and stating that Test 12 is pending.", scene_type: "data table", setting: None, activity_type: Some("evaluation"), user_intent: Some("reviewing latency test results"), visible_objects: ["table", "text"], people_roles: [], entities: ["latency evaluation", "test results", "performance metrics", "table", "text"], actions: ["displaying data"], topics: ["latency evaluation", "test results", "performance metrics"], search_aliases: ["latency test results", "baseline and candidate times", "evaluation table"], confidence: 0.9, model_id: "qwen3-vl-2b" }
```

## large-grid.png

```text
ImageSemanticInsight { summary_short: "An 8 by 8 grid inventory map with numbered cells, each containing a two-part identifier.", summary_detailed: "The image displays an 8x8 grid of colored boxes, each labeled with a two-part code such as '1-1', '2-1', etc., representing inventory items. The labels are organized in a structured format, likely for an inventory or tracking system.", scene_type: "inventory map", setting: Some("digital interface"), activity_type: Some("inventory display"), user_intent: Some("view inventory grid"), visible_objects: ["grid", "inventory map"], people_roles: [], entities: ["inventory", "tracking", "management", "grid", "inventory map"], actions: [], topics: ["inventory", "tracking", "management"], search_aliases: ["inventory grid", "8x8 inventory map", "inventory code system"], confidence: 0.9, model_id: "qwen3-vl-2b" }
```

The shapes output incorrectly counts three shapes instead of two; the desktop omits the do-not-ship condition, the table omits the numeric comparison, and the grid does not enumerate every label. Context sizing preserved these existing errors; this is not an accuracy result.
