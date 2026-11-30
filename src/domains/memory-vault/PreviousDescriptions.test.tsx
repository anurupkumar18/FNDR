import { describe, expect, it } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import { PreviousDescriptions } from "./PreviousDescriptions";

describe("Previous descriptions", () => {
    it("keeps retained generated history collapsed and labels it as unverified", () => {
        render(<PreviousDescriptions rawEvidence={{ parsed_raw_evidence: { review_history: [{
            at_ms: 1_800_000_000_000, interpretation: "derived_unverified",
            previous: { display_summary: "Earlier summary", memory_context: "Earlier context" },
        }] } }} />);
        const disclosure = screen.getByText("Previous descriptions").closest("details");
        expect(disclosure).not.toHaveAttribute("open");
        fireEvent.click(screen.getByText("Previous descriptions"));
        expect(disclosure).toHaveAttribute("open");
        expect(screen.getByText("Earlier summary")).toBeInTheDocument();
        expect(screen.getByText("Earlier context")).toBeInTheDocument();
        expect(screen.getByText(/not source text/)).toBeInTheDocument();
    });
    it("ignores malformed and unsupported entries", () => {
        const { container } = render(<PreviousDescriptions rawEvidence={{ parsed_raw_evidence: { review_history: [null, { interpretation: "unknown", previous: { memory_context: "not shown" } }] } }} />);
        expect(container).toBeEmptyDOMElement();
    });
});
