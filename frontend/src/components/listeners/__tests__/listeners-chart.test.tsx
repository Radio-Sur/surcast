import { beforeEach, describe, expect, it, vi } from "vitest";
import { ListenersChart } from "@/components/listeners/listeners-chart";
import { render, screen } from "@/test/test-utils";

interface ChartProps {
  dataset: { listeners: number; unique: number | null }[];
  series: { dataKey: string }[];
}

const chart = vi.hoisted(() => ({ props: undefined as unknown }));
vi.mock("@mui/x-charts/LineChart", () => ({
  lineClasses: { area: "area" },
  LineChart: (props: unknown) => {
    chart.props = props;
    return <div data-testid="chart" />;
  },
}));

const drawn = () => chart.props as ChartProps;

beforeEach(() => {
  chart.props = undefined;
});

describe("ListenersChart", () => {
  it("leaves a gap, not a zero, where the unique count is unknown", () => {
    render(
      <ListenersChart
        height={200}
        points={[
          { time: "2026-01-01T00:00:00Z", listeners: 5, unique: null },
          { time: "2026-01-01T01:00:00Z", listeners: 8, unique: 6 },
        ]}
      />,
    );
    expect(drawn().dataset.map((point) => point.unique)).toEqual([null, 6]);
    expect(drawn().series.map((line) => line.dataKey)).toEqual(["listeners", "unique"]);
  });

  it("draws only connections when every sample predates unique counts", () => {
    render(<ListenersChart height={200} points={[{ time: "2026-01-01T00:00:00Z", listeners: 5, unique: null }]} />);
    expect(drawn().series.map((line) => line.dataKey)).toEqual(["listeners"]);
  });

  it("explains missing data instead of drawing an empty chart", () => {
    render(<ListenersChart height={200} points={[]} />);
    expect(screen.getByText("No listener data yet.")).toBeInTheDocument();
    expect(screen.queryByTestId("chart")).not.toBeInTheDocument();
  });
});
