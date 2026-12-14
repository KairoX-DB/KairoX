#!/usr/bin/env python3
"""Record golden responses from a real KairosDB 1.3.

    python3 tests/golden/record.py http://127.0.0.1:18080 [case ...]

Writes tests/golden/cases/<name>.json, each naming its data set
(cases/_data_<set>.json), the request sent and the response KairoX must
reproduce. The cases are defined
here so they can be re-recorded at any time. Standard library only.
"""

import json
import sys
import time
import urllib.request
from pathlib import Path

BASE = 1_704_067_200_000  # 2024-01-01T00:00:00Z
MIN = 60_000
HOUR = 3_600_000
DAY = 86_400_000


def series_data(metric):
    """Three series with irregular timestamps, longs and doubles, shared timestamps."""
    a = [[BASE + i * 17_000, i % 7] for i in range(400)]                      # longs, every 17 s
    b = [[BASE + i * 30_000, round(i * 0.75 - 20, 3)] for i in range(250)]    # doubles, every 30 s
    c = [[BASE + i * 17_000, 100 - i] for i in range(0, 400, 3)]              # shares timestamps with a
    return [
        {"name": metric, "tags": {"host": "a", "dc": "x"}, "datapoints": a},
        {"name": metric, "tags": {"host": "b", "dc": "x"}, "datapoints": b},
        {"name": metric, "tags": {"host": "c", "dc": "y"}, "datapoints": c},
    ]


def monthly_data(metric):
    # One point every 6 hours for ~5 months, crossing month ends in UTC and +05:30.
    return [{"name": metric, "tags": {"host": "m"},
             "datapoints": [[BASE + i * 6 * HOUR + 1_800_000, i] for i in range(4 * 150)]}]


Y2022 = 1_640_995_200_000  # 2022-01-01T00:00:00Z


def yearly_data(metric):
    """A point every 7 hours for 3 years from 2022 (crosses year ends,
    month ends of every length and the DST changes of New York, Berlin and
    Sydney), plus every 10 minutes on the days around the 2024 changes."""
    pts = [[Y2022 + i * 7 * HOUR + 1_234, i % 97] for i in range(3 * 365 * 24 // 7)]
    for day in (BASE + 68 * DAY, BASE + 89 * DAY, BASE + 96 * DAY, BASE + 300 * DAY, BASE + 307 * DAY):
        pts += [[day + i * 10 * MIN + 5_000, i % 13] for i in range(3 * 144)]
    pts = sorted({t: v for t, v in pts}.items())
    return [{"name": metric, "tags": {"host": "y"}, "datapoints": [[t, v] for t, v in pts]}]


METERS = [f"EM-{i:02d}" for i in range(1, 11)]
METER_METRICS = ["golden.meter.power", "golden.meter.voltage", "golden.meter.current"]
METER_START = BASE - 3 * DAY  # 50 days: crosses KairoX's 3-week storage rows


def meters_data(_metric=None):
    """Ten meters on two sites and three feeders, three metrics, a point every
    2 hours for 50 days with per-meter offsets. EM-03 stores longs, EM-10
    has a 3-day gap, EM-07's power goes negative (export)."""
    out = []
    for i, meter in enumerate(METERS, 1):
        tags = {"meter": meter, "site": "plant1" if i <= 5 else "plant2",
                "feeder": ["incomer", "line-a", "line-b"][(i - 1) % 3]}
        for k, metric in enumerate(METER_METRICS):
            pts = []
            for n in range(600):
                if i == 10 and 200 <= n < 236:
                    continue
                t = METER_START + n * 2 * HOUR + i * 61_000
                base = [40 + 9 * i, 228 + i * 0.4, 60 + 5 * i][k]
                wave = [(n * 7 + i * 3) % 23 - 11, (n * 5 + i) % 9 * 0.37, (n * 3 + i * 2) % 17 - 8][k]
                v = base + wave
                if i == 7 and k == 0 and n % 50 < 10:
                    v = -v
                pts.append([t, int(v) if i == 3 else round(v, 3)])
            out.append({"name": metric, "tags": tags, "datapoints": pts})
    return out


def q(metric, aggs=None, start=BASE, end=BASE + 3 * HOUR, **extra):
    m = {"name": metric}
    if aggs is not None:
        m["aggregators"] = aggs
    m.update(extra)
    return {"start_absolute": start, "end_absolute": end, "metrics": [m]}


def samp(v, unit):
    return {"value": v, "unit": unit}


def cases():
    out = {}
    m = "golden.main"
    out["raw"] = (series_data, q(m))
    out["tag_filter"] = (series_data, q(m, tags={"dc": ["x"], "host": "b"}))
    out["group_by_tag"] = (series_data, q(m, [{"name": "sum", "sampling": samp(10, "minutes")}],
                                            group_by=[{"name": "tag", "tags": ["dc"]}]))
    out["limit_desc"] = (series_data, q(m, tags={"host": "a"}, limit=5, order="desc"))
    out["limit_asc"] = (series_data, q(m, tags={"host": "a"}, limit=5))
    for name in ["sum", "avg", "min", "max", "count", "dev"]:
        out[f"{name}_10m"] = (series_data, q(m, [{"name": name, "sampling": samp(10, "minutes")}]))
    # first, last and least_squares on one series: KairosDB orders points of
    # different series with equal timestamps arbitrarily.
    for name, host in [("first", "b"), ("last", "a"), ("least_squares", "b")]:
        out[f"{name}_10m"] = (series_data, q(m, [{"name": name, "sampling": samp(10, "minutes")}], tags={"host": host}))
    out["last_align_start"] = (series_data, q(m, [{"name": "last", "sampling": samp(10, "minutes"),
                                                  "align_start_time": True}], tags={"host": "a"}))
    out["first_align_end"] = (series_data, q(m, [{"name": "first", "sampling": samp(10, "minutes"),
                                                 "align_end_time": True}], start=BASE + 5000, tags={"host": "a"}))
    # Bucket origin: start of the query start's day, week or month.
    out["count_7m_offset"] = (series_data, q(m, [{"name": "count", "sampling": samp(7, "minutes")}],
                                             start=BASE + 77 * MIN + 5000, tags={"host": "a"}))
    out["count_13s_offset"] = (series_data, q(m, [{"name": "count", "sampling": samp(13, "seconds"),
                                                  "align_start_time": True}],
                                              start=BASE + 51 * MIN + 35000, tags={"host": "a"}))
    out["count_25m_align"] = (series_data, q(m, [{"name": "count", "sampling": samp(25, "minutes"),
                                                 "align_sampling": True, "align_start_time": True}],
                                             start=BASE + 77 * MIN + 5000))
    out["query_tags"] = (series_data, dict(q(m, tags={"dc": "x"}), _path="/api/v1/datapoints/query/tags"))
    out["sum_default_sampling"] = (series_data, q(m, [{"name": "sum"}]))
    out["count_align_sampling"] = (series_data, q(m, [{"name": "count", "sampling": samp(7, "minutes"),
                                                      "align_sampling": True}], start=BASE + 95_000))
    out["count_align_start"] = (series_data, q(m, [{"name": "count", "sampling": samp(7, "minutes"),
                                                   "align_start_time": True}], start=BASE + 95_000))
    out["count_align_end"] = (series_data, q(m, [{"name": "count", "sampling": samp(7, "minutes"),
                                                 "align_end_time": True}], start=BASE + 95_000))
    out["avg_align_sampling_start"] = (series_data, q(m, [{"name": "avg", "sampling": samp(1, "hours"),
                                                          "align_sampling": True, "align_start_time": True}],
                                                      start=BASE + 20 * MIN))
    out["percentile_95"] = (series_data, q(m, [{"name": "percentile", "percentile": 0.95,
                                               "sampling": samp(15, "minutes")}]))
    out["percentile_50"] = (series_data, q(m, [{"name": "percentile", "percentile": 0.5,
                                               "sampling": samp(15, "minutes")}], tags={"host": "a"}))
    out["diff"] = (series_data, q(m, [{"name": "diff"}], tags={"host": "b"}))
    out["div"] = (series_data, q(m, [{"name": "div", "divisor": 4}], tags={"host": "a"}))
    out["scale"] = (series_data, q(m, [{"name": "scale", "factor": -2.5}], tags={"host": "b"}))
    out["rate_seconds"] = (series_data, q(m, [{"name": "rate", "unit": "seconds",
                                              "sampling": samp(1, "seconds")}], tags={"host": "b"}))
    out["rate_minutes"] = (series_data, q(m, [{"name": "rate", "unit": "minutes",
                                              "sampling": samp(1, "minutes")}], tags={"host": "a"}))
    out["sampler_minutes"] = (series_data, q(m, [{"name": "sampler", "unit": "minutes"}], tags={"host": "b"}))
    out["chain_sum_rate"] = (series_data, q(m, [{"name": "sum", "sampling": samp(5, "minutes")},
                                                {"name": "diff"}, {"name": "scale", "factor": 2}]))
    out["unknown_metric"] = (series_data, q("golden.does_not_exist"))

    # Phase 2: the other six aggregators.
    out["filter_gt"] = (series_data, q(m, [{"name": "filter", "filter_op": "gt", "threshold": 3}], tags={"host": "a"}))
    out["filter_lte_doubles"] = (series_data, q(m, [{"name": "filter", "filter_op": "lte", "threshold": -10.5}],
                                                tags={"host": "b"}))
    out["filter_ne_after_sum"] = (series_data, q(m, [{"name": "count", "sampling": samp(5, "minutes")},
                                                     {"name": "filter", "filter_op": "ne", "threshold": 18}],
                                                 tags={"host": "a"}))
    out["gaps_20s"] = (series_data, q(m, [{"name": "gaps", "sampling": samp(20, "seconds")}],
                                      start=BASE - 60_000, end=BASE + 100_000, tags={"host": "b"}))
    out["gaps_trim"] = (series_data, q(m, [{"name": "gaps", "sampling": samp(20, "seconds"), "trim": True}],
                                       start=BASE - 60_000, end=BASE + 100_000, tags={"host": "b"}))
    out["gaps_1m_end"] = (series_data, q(m, [{"name": "gaps", "sampling": samp(1, "minutes")}],
                                         start=BASE + 6700_000, end=BASE + 7200_000, tags={"host": "a"}))
    out["sum_then_gaps"] = (series_data, q(m, [{"name": "sum", "sampling": samp(1, "minutes")},
                                               {"name": "gaps", "sampling": samp(30, "seconds")}],
                                           end=BASE + 20 * MIN, tags={"host": "b"}))
    for how in ["first", "last", "both"]:
        out[f"trim_{how}"] = (series_data, q(m, [{"name": "trim", "trim": how}], end=BASE + 10 * MIN,
                                             tags={"host": "b"}))
    out["sma_3"] = (series_data, q(m, [{"name": "sma", "size": 3}], tags={"host": "a"}))
    out["sma_5_doubles"] = (series_data, q(m, [{"name": "sma", "size": 5}], tags={"host": "b"}))
    out["score_ascending"] = (series_data, q(m, [{"name": "score", "order": "ascending", "thresholds": [
        {"value": 4}, {"value": 1, "boundary": "inferior"}]}], tags={"host": "a"}))
    out["score_descending"] = (series_data, q(m, [{"name": "score", "order": "descending", "thresholds": [
        {"value": 3, "boundary": "inferior"}, {"value": 5}]}], tags={"host": "a"}))
    out["save_as_group"] = (series_data, q(m, [{"name": "sum", "sampling": samp(10, "minutes")},
                                               {"name": "save_as", "metric_name": "golden.saved"}],
                                           group_by=[{"name": "tag", "tags": ["dc"]}]))

    # Phase 2: group by value, time and bin.
    out["group_value"] = (series_data, q(m, group_by=[{"name": "value", "range_size": 10}], end=BASE + 10 * MIN,
                                         tags={"host": "b"}))
    out["group_value_sum"] = (series_data, q(m, [{"name": "sum", "sampling": samp(1, "minutes")}],
                                             group_by=[{"name": "value", "range_size": 3}], end=BASE + 10 * MIN,
                                             tags={"host": "a"}))
    out["group_time"] = (series_data, q(m, group_by=[{"name": "time", "range_size": samp(1, "minutes"),
                                                      "group_count": 3}],
                                        start=BASE + 30_000, end=BASE + 10 * MIN, tags={"host": "a"}))
    out["group_bin"] = (series_data, q(m, group_by=[{"name": "bin", "bins": [2, 4.5]}], end=BASE + 10 * MIN,
                                       tags={"host": "a"}))
    out["group_time_bin"] = (series_data, q(m, group_by=[{"name": "time", "range_size": samp(1, "minutes"),
                                                          "group_count": 2}, {"name": "bin", "bins": [3]}],
                                            end=BASE + 5 * MIN, tags={"host": "a"}))
    out["group_tag_value"] = (series_data, q(m, group_by=[{"name": "tag", "tags": ["host"]},
                                                         {"name": "value", "range_size": 3}],
                                             end=BASE + 5 * MIN, tags={"host": ["a", "b"]}))

    meter_cases(out)

    mm = "golden.monthly"
    end = BASE + 150 * DAY
    out["count_months_utc"] = (monthly_data, q(mm, [{"name": "count", "sampling": samp(1, "months"),
                                                     "align_sampling": True, "align_start_time": True}],
                                               start=BASE, end=end))
    tzq = q(mm, [{"name": "count", "sampling": samp(1, "months"), "align_sampling": True,
                  "align_start_time": True}], start=BASE, end=end)
    tzq["time_zone"] = "Asia/Kolkata"
    out["count_months_kolkata"] = (monthly_data, tzq)
    out["sum_weeks_utc"] = (monthly_data, q(mm, [{"name": "sum", "sampling": samp(1, "weeks"),
                                                 "align_sampling": True}], start=BASE, end=BASE + 60 * DAY))
    for label, start, unit, v in [("7h", BASE + 10 * DAY + 5 * HOUR + 7 * MIN + 3000, "hours", 7),
                                  ("5d", BASE + 40 * DAY + 17 * HOUR, "days", 5),
                                  ("weeks", BASE + 10 * DAY + 5 * HOUR, "weeks", 1),
                                  ("months", BASE + 40 * DAY + 17 * HOUR, "months", 1)]:
        out[f"count_{label}_offset"] = (monthly_data, q(mm, [{"name": "count", "sampling": samp(v, unit),
                                                             "align_start_time": True}],
                                                        start=start, end=start + 60 * DAY))
    out["sum_days_berlin"] = (monthly_data, dict(q(mm, [{"name": "sum", "sampling": samp(1, "days"),
                                                         "align_sampling": True, "align_start_time": True}],
                                                   start=BASE + 80 * DAY, end=BASE + 95 * DAY),
                                                 time_zone="Europe/Berlin"))
    calendar_cases(out)
    return out


def calendar_cases(out):
    """align_sampling, align_start_time and align_end_time with calendar
    units (months, years) and time zones, including DST changes."""
    yy = "golden.yearly"
    y_end = Y2022 + 3 * 365 * DAY

    def cal(name, agg, v, unit, start, end, tz=None, **flags):
        a = {"name": agg, "sampling": samp(v, unit)}
        a.update(flags)
        body = q(yy, [a], start=start, end=end)
        if tz:
            body["time_zone"] = tz
        out[f"cal_{name}"] = (yearly_data, body)

    both = {"align_sampling": True, "align_start_time": True}
    cal("count_years_utc", "count", 1, "years", Y2022, y_end, **both)
    cal("count_years_new_york", "count", 1, "years", Y2022, y_end, "America/New_York", **both)
    cal("sum_years_end_kolkata", "sum", 1, "years", Y2022, y_end, "Asia/Kolkata",
        align_sampling=True, align_end_time=True)
    cal("count_years_offset", "count", 1, "years", Y2022 + 100 * DAY + 3 * HOUR, y_end, align_start_time=True)
    cal("count_years_first_point", "count", 1, "years", Y2022 + 100 * DAY + 3 * HOUR, y_end)
    cal("count_2months_end", "count", 2, "months", Y2022 + 20 * DAY, Y2022 + 400 * DAY, align_end_time=True)
    cal("count_3months_sampling_ny", "count", 3, "months", Y2022 + 45 * DAY, Y2022 + 800 * DAY,
        "America/New_York", align_sampling=True)
    cal("max_months_sydney", "max", 1, "months", Y2022, Y2022 + 500 * DAY, "Australia/Sydney", **both)
    cal("avg_months_berlin_end", "avg", 1, "months", Y2022 + 59 * DAY, Y2022 + 430 * DAY, "Europe/Berlin",
        align_end_time=True)
    cal("count_weeks_kolkata", "count", 1, "weeks", BASE + 3 * DAY + 7 * HOUR, BASE + 120 * DAY, "Asia/Kolkata",
        **both)
    # Days and hours across DST changes (New York 2024-03-10 and 2024-11-03,
    # Berlin 2024-03-31, Sydney 2024-04-07).
    cal("count_days_ny_spring", "count", 1, "days", BASE + 66 * DAY, BASE + 73 * DAY, "America/New_York", **both)
    cal("count_days_ny_fall", "count", 1, "days", BASE + 298 * DAY, BASE + 312 * DAY, "America/New_York", **both)
    cal("count_hours_ny_fall", "count", 1, "hours", BASE + 307 * DAY, BASE + 309 * DAY + 6 * HOUR,
        "America/New_York", **both)
    cal("sum_3h_berlin_spring_end", "sum", 3, "hours", BASE + 89 * DAY + 2 * HOUR, BASE + 91 * DAY,
        "Europe/Berlin", align_sampling=True, align_end_time=True)
    cal("count_days_sydney_fall_no_align", "count", 1, "days", BASE + 95 * DAY + 13 * HOUR, BASE + 99 * DAY,
        "Australia/Sydney")
    cal("count_7m_sampling_ny", "count", 7, "minutes", BASE + 68 * DAY + 3 * HOUR + 11_000,
        BASE + 68 * DAY + 9 * HOUR, "America/New_York", align_sampling=True)
    cal("last_45m_start_kolkata", "last", 45, "minutes", BASE + 300 * DAY + 17 * MIN, BASE + 301 * DAY,
        "Asia/Kolkata", align_start_time=True)


def meter_cases(out):
    """Tag filters x group by x aggregators on ten meters. Three slices of the
    cross product keep the count down: every filter with every grouping
    (daily average), every grouping with every aggregator (plant1), every
    filter with every aggregator (no grouping)."""
    pw = "golden.meter.power"
    start, end = METER_START, METER_START + 50 * DAY
    filters = {
        "all": {},
        "plant1": {"site": "plant1"},
        "three_meters": {"meter": ["EM-02", "EM-05", "EM-07"]},
        "plant2_line_a": {"site": "plant2", "feeder": "line-a"},
        "no_match": {"meter": "EM-99"},
    }
    groupings = {
        "none": [],
        "meter": [{"name": "tag", "tags": ["meter"]}],
        "site": [{"name": "tag", "tags": ["site"]}],
        "site_feeder": [{"name": "tag", "tags": ["site", "feeder"]}],
        "time": [{"name": "time", "range_size": samp(1, "days"), "group_count": 7}],
        "value": [{"name": "value", "range_size": 25}],
        "bin": [{"name": "bin", "bins": [50, 90]}],
        "site_time": [{"name": "tag", "tags": ["site"]},
                      {"name": "time", "range_size": samp(1, "days"), "group_count": 7}],
    }
    aggs = {
        "avg_1d": [{"name": "avg", "sampling": samp(1, "days"), "align_sampling": True}],
        "sum_6h": [{"name": "sum", "sampling": samp(6, "hours")}],
        "max_1w": [{"name": "max", "sampling": samp(1, "weeks"), "align_sampling": True,
                    "align_start_time": True}],
        "min_12h": [{"name": "min", "sampling": samp(12, "hours"), "align_sampling": True}],
        "count_1d": [{"name": "count", "sampling": samp(1, "days")}],
        "p90_1d": [{"name": "percentile", "percentile": 0.9, "sampling": samp(1, "days"), "align_sampling": True}],
        "dev_1d": [{"name": "dev", "sampling": samp(1, "days"), "align_sampling": True}],
        "avg_then_max": [{"name": "avg", "sampling": samp(4, "hours"), "align_sampling": True},
                         {"name": "max", "sampling": samp(1, "days"), "align_sampling": True}],
    }

    def add(name, f, g, a, **extra):
        out[f"meters_{name}"] = (meters_data, q(pw, aggs[a], start=start, end=end, tags=filters[f],
                                                group_by=groupings[g], **extra))

    for f in filters:
        for g in groupings:
            add(f"{f}__{g}__avg_1d", f, g, "avg_1d")
    for g in groupings:
        for a in aggs:
            if a != "avg_1d":
                add(f"plant1__{g}__{a}", "plant1", g, a)
    for f in filters:
        for a in aggs:
            if a != "avg_1d" and f != "plant1":
                add(f"{f}__none__{a}", f, "none", a)
    # Raw points, a partial range, a time zone and a query over three metrics.
    out["meters_raw_two_meters"] = (meters_data, q(pw, start=start + 10 * DAY, end=start + 12 * DAY,
                                                   tags={"meter": ["EM-03", "EM-10"]}))
    out["meters_raw_gap_group_meter"] = (meters_data, q(pw, start=start + 15 * DAY, end=start + 21 * DAY,
                                                        tags={"meter": ["EM-09", "EM-10"]},
                                                        group_by=groupings["meter"]))
    out["meters_mid_row_avg_kolkata"] = (meters_data, dict(q(pw, aggs["avg_1d"], start=start + 17 * DAY + 5 * HOUR,
                                                             end=start + 29 * DAY + 7 * HOUR,
                                                             group_by=groupings["site"]),
                                                           time_zone="Asia/Kolkata"))
    multi = {"start_absolute": start, "end_absolute": end, "metrics": [
        {"name": m, "tags": {"site": "plant2"}, "group_by": groupings["site_feeder"],
         "aggregators": aggs["avg_1d"]} for m in METER_METRICS]}
    out["meters_three_metrics"] = (meters_data, multi)


def post(base, path, body):
    req = urllib.request.Request(base + path, data=json.dumps(body).encode(),
                                 headers={"Content-Type": "application/json"}, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            data = r.read()
            return r.status, (json.loads(data) if data else None)
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"null")


def main():
    base = sys.argv[1].rstrip("/") if len(sys.argv) > 1 else "http://127.0.0.1:18080"
    out_dir = Path(__file__).parent / "cases"
    out_dir.mkdir(exist_ok=True)
    only = set(sys.argv[2:])
    written = set()
    for name, (data_fn, query) in cases().items():
        if only and name not in only:
            continue
        metric = data_fn.__name__
        data = data_fn({series_data: "golden.main", monthly_data: "golden.monthly", yearly_data: "golden.yearly"}.get(data_fn))
        if metric not in written:
            s, r = post(base, "/api/v1/datapoints", data)
            assert s == 204, (s, r)
            written.add(metric)
            (out_dir / f"_data_{metric}.json").write_text(json.dumps(data) + "\n")
            time.sleep(3 if len(data) < 10 else 15)  # KairosDB writes asynchronously
        path = query.pop("_path", "/api/v1/datapoints/query")
        s, resp = post(base, path, query)
        case = {"data": metric, "path": path, "query": query, "status": s, "response": resp}
        (out_dir / f"{name}.json").write_text(json.dumps(case, indent=1, sort_keys=True) + "\n")
        print(f"{name}: {s}")


if __name__ == "__main__":
    main()
