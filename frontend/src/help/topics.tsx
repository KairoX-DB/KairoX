// The text behind every "?" in the UI. Each topic says what the thing is in plain words, gives an example with
// numbers, and names its page in the docs (website/src/content/docs; topics.test.ts checks that page and heading exist).
// The examples about compression and roll-ups are the ones worked through in the docs: change both together.

import type { ReactNode } from 'react'
import OvenChart from './OvenChart.tsx'

export interface HelpText {
  title: string
  body: ReactNode
  example?: ReactNode
  /** Page path and heading in the docs. */
  doc: string
}

const topics = {
  // ---- Assets
  assets: {
    title: 'Asset tree',
    body: (
      <p>
        Your plant drawn as a tree: company, site, area, line, machine. Attach each machine to the metrics that measure
        it, and people can look for “Oven” instead of remembering <code>line2.oven.temp</code>.
      </p>
    ),
    example: <p>Acme Foods / Pune plant / Bakery hall / Line 2 / Oven</p>,
    doc: 'guides/assets/#use-it-in-the-web-ui',
  },
  assetLevel: {
    title: 'ISA-95 level',
    body: (
      <p>
        What kind of thing this is. ISA-95 is the standard list of plant levels, from the whole company down to a single
        sensor. A child is always a deeper level than its parent; you may skip levels you do not need.
      </p>
    ),
    example: (
      <p>
        Pune plant is a <strong>Site</strong>, Line 2 a <strong>Production line</strong>, the oven on it a{' '}
        <strong>Work cell</strong>.
      </p>
    ),
    doc: 'guides/assets/#the-levels',
  },
  boundSeries: {
    title: 'Bound series',
    body: (
      <>
        <p>
          A bound series is a link between a machine and one of its measurements. It gives the metric a plain name and a
          unit. The data itself is not copied or changed.
        </p>
        <p>
          <strong>Tags</strong> pick the right series when several machines share one metric. Leave them empty to take
          every series of the metric.
        </p>
      </>
    ),
    example: (
      <p>
        All energy meters write to <code>site.energy.kwh</code>. On the asset “Oven”, bind the name{' '}
        <strong>energy</strong> to that metric with the tag <code>meter=OV2</code> and the unit <strong>kWh</strong>. The
        oven then shows only its own meter.
      </p>
    ),
    doc: 'guides/assets/#bound-series-an-example',
  },

  // ---- Compression
  compression: {
    title: 'Compression rules',
    body: (
      <>
        <p>
          A sensor read every second mostly repeats itself. A rule tells KairoX which readings it may skip, so you store
          far fewer and the chart still looks the same.
        </p>
        <p>
          You choose the largest error you accept, the <strong>deviation</strong>. With no rules, every value is stored.
        </p>
      </>
    ),
    example: (
      <p>
        An oven at 180.0, 180.2, 179.9, 180.1 °C is really just “180”. With a deviation of 0.5 °C, KairoX does not store
        each of those small wobbles.
      </p>
    ),
    doc: 'guides/compression/#which-method-do-i-need',
  },
  typeLock: {
    title: 'Type lock',
    body: (
      <>
        <p>
          A metric normally takes every kind of value, and averages use only the numbers. A type lock makes a metric
          accept one type only: a value of any other type is refused, and its sender gets an error.
        </p>
        <p>Only a metric without data can be locked, so set the lock before the first value arrives.</p>
      </>
    ),
    example: (
      <p>
        <code>line1.energy.kwh</code> is locked to number. A gateway sends 10, <code>"ERROR"</code> and 11: 10 and 11 are
        saved, <code>"ERROR"</code> is refused.
      </p>
    ),
    doc: 'guides/data-types/#lock-a-metric-to-one-type',
  },
  compressionMetric: {
    title: 'Metric or prefix',
    body: (
      <p>
        Which metrics the rule is for: one exact name, or a beginning followed by <code>*</code> for every metric that
        starts that way. When several rules fit a metric, the longest one wins.
      </p>
    ),
    example: (
      <p>
        <code>line1.*</code> covers all of line 1. Add <code>line1.oven.temp</code> as well, and the oven temperature
        follows its own rule.
      </p>
    ),
    doc: 'guides/compression/#one-metric-or-many',
  },
  compressionMode: {
    title: 'Swinging door or deadband?',
    body: (
      <>
        <p>
          <strong>Swinging door</strong> keeps the corners and joins them with straight lines. Use it for values that
          drift: temperature, level, pressure, flow, energy counters.
        </p>
        <OvenChart kept={[0, 4, 9, 12]} />
        <p>
          <strong>Deadband</strong> keeps a value only when it has moved more than the deviation since the last one it
          kept. Use it for values that jump and then stay: set points, speed steps, a valve position.
        </p>
        <OvenChart kept={[0, 5, 6, 7, 8, 9]} steps />
        <p>
          <strong>Not sure?</strong> Take swinging door for measurements.
        </p>
      </>
    ),
    example: (
      <p>
        The charts show 13 oven readings with a deviation of 0.5 °C. Swinging door stores 4 of them, deadband 6.
      </p>
    ),
    doc: 'guides/compression/#the-same-readings-both-ways',
  },
  compressionDeviation: {
    title: 'Deviation',
    body: (
      <>
        <p>
          The largest error you accept, in the metric's own unit. Bigger stores less; smaller is closer to the original.
        </p>
        <p>
          Start with the accuracy of the sensor: differences smaller than that are noise anyway. 0 skips only values that
          add nothing at all.
        </p>
      </>
    ),
    example: (
      <p>
        A temperature sensor is accurate to ±0.5 °C, so enter <strong>0.5</strong>. A tank level in percent that matters
        to the nearest 1 %: enter <strong>0.5</strong> or <strong>1</strong>.
      </p>
    ),
    doc: 'guides/compression/#choose-the-deviation',
  },
  compressionInterval: {
    title: 'Store at least every',
    body: (
      <p>
        Stores a value after this long even when nothing changed. It shows that the sensor is still alive, and live
        charts show the newest reading either way. 0 means no limit.
      </p>
    ),
    example: (
      <p>
        A tank stays at 40 % all night. With <strong>60</strong> minutes you still get about one point per hour, so a
        quiet tank and a dead sensor look different.
      </p>
    ),
    doc: 'guides/compression/#store-at-least-every',
  },
  compressionExisting: {
    title: 'Compress existing data',
    body: (
      <>
        <p>
          A rule only works on new values. This applies it to values already stored and deletes the ones it would have
          skipped.
        </p>
        <p>
          Deleted values cannot be brought back. Use <strong>Count first</strong>: it deletes nothing and tells you how
          many would go.
        </p>
      </>
    ),
    doc: 'guides/compression/#3-compress-data-already-stored',
  },
  compressionTry: {
    title: 'Try a rule',
    body: (
      <>
        <p>Shows what a rule would do to data you already have. Nothing is changed, so try as often as you like.</p>
        <p>
          Dots are the values it keeps and the dashed line is what you would read back. If that line is too far from the
          original, lower the deviation; if it is on top of it, try a higher one.
        </p>
      </>
    ),
    example: (
      <p>
        Try 0.5, then 1, then 2, and stop at the last one whose line is still good enough. Then add that rule under
        Compression.
      </p>
    ),
    doc: 'guides/compression/#1-try-a-rule-on-stored-data',
  },
  compressionStats: {
    title: 'Ratio',
    body: (
      <p>
        How many values came in for each one stored. The counts start again when the server restarts.
      </p>
    ),
    example: <p>10,000 received and 500 stored is 20 : 1. Only 5 % of the values take up space.</p>,
    doc: 'guides/compression/#read-the-numbers-on-the-page',
  },

  // ---- Rollups
  rollups: {
    title: 'Roll-ups',
    body: (
      <>
        <p>
          A roll-up makes a small summary of a metric on a timer and stores it as a new metric. Charts over months or
          years then read the summary and open much faster.
        </p>
        <p>The original data stays as it is.</p>
      </>
    ),
    example: (
      <p>
        A power meter read every second makes 86,400 values a day. Its hourly average makes 24.
      </p>
    ),
    doc: 'guides/rollups/#what-a-roll-up-does',
  },
  rollupSaveAs: {
    title: 'Save as',
    body: (
      <p>
        The name of the new metric that holds the summary. Say in the name what it is. Use a new name, not the metric you
        read from.
      </p>
    ),
    example: (
      <p>
        <code>plant.power</code> averaged every hour: <code>plant.power.avg_1h</code>
      </p>
    ),
    doc: 'guides/rollups/#fill-in-the-form',
  },
  rollupAggregator: {
    title: 'Aggregator',
    body: (
      <>
        <p>How the values of each hour, day or other interval become one value.</p>
        <p>
          <strong>avg</strong> typical value · <strong>twa</strong> the average to use for a compressed metric:{' '}
          <em>straight lines</em> for swinging door, <em>steps</em> for deadband · <strong>max</strong>, <strong>min</strong> peaks and dips ·{' '}
          <strong>sum</strong> totals of amounts · <strong>count</strong> how many values · <strong>last</strong> the
          reading at the end · <strong>dev</strong> how much it varies · <strong>percentile</strong> 95 % of
          the values are below it (change 0.95 in the task's JSON)
        </p>
      </>
    ),
    example: (
      <p>
        Values 40, 50 and 60 in one hour: avg 50, max 60, min 40, sum 150, count 3, last 60.
      </p>
    ),
    doc: 'guides/rollups/#choose-the-aggregator',
  },
  rollupEvery: {
    title: 'Every',
    body: (
      <p>
        How often the task runs, and also how much time each summary value covers.
      </p>
    ),
    example: <p>1 hours: one value per hour, updated at the top of every hour.</p>,
    doc: 'guides/rollups/#how-far-back-it-goes',
  },
  rollupStartFrom: {
    title: 'Start from',
    body: (
      <p>
        How far back the first run reads. Choose more to summarise data you already have. A long history takes a while
        the first time.
      </p>
    ),
    example: <p>The last year, with one value per hour: 8,760 values for each series.</p>,
    doc: 'guides/rollups/#how-far-back-it-goes',
  },
  rollupTimeZone: {
    title: 'Time zone',
    body: <p>Where a day, week or month begins and ends.</p>,
    example: (
      <p>
        A daily total in Asia/Kolkata runs from midnight to midnight in India. In UTC it runs from 5:30 AM to 5:30 AM
        in India.
      </p>
    ),
    doc: 'guides/rollups/#days-in-your-time-zone',
  },
  rollupLate: {
    title: 'Late values',
    body: (
      <>
        <p>
          Off: a period that is over keeps its value. On: when readings arrive for it later, or are corrected or
          deleted, that period is calculated again. It is done once for each period, not for each reading.
        </p>
        <p>If you delete readings while it is on, their roll-up values are deleted too.</p>
      </>
    ),
    example: (
      <p>
        A data logger is offline for a week, then sends 604,800 readings. With this on, its 168 hours are filled in a
        minute or so after the upload ends. With it off, they stay empty.
      </p>
    ),
    doc: 'guides/rollups/#values-that-arrive-late',
  },
  rollupGroupBy: {
    title: 'Group by tags',
    body: (
      <p>
        Keeps a separate summary for each value of these tags. Leave it empty and all series are mixed into one number.
      </p>
    ),
    example: (
      <p>
        Meter M1 averages 50 kW and M2 averages 10 kW. With <code>meter</code> you get 50 and 10; without it you get one
        value, 30.
      </p>
    ),
    doc: 'guides/rollups/#group-by-tags',
  },

  // ---- Query
  queryMetric: {
    title: 'Metric',
    body: (
      <p>
        The name of the measurement to show. Type part of the name to search. One metric can hold many series, one for
        each combination of tags.
      </p>
    ),
    example: (
      <p>
        <code>plant.power</code> with the tag <code>meter</code> = M1 or M2 is one metric with two series.
      </p>
    ),
    doc: 'guides/query-explorer/#metric-and-series',
  },
  queryGroupBy: {
    title: 'Group by',
    body: (
      <p>
        Splits the result into several lines. By <strong>tag</strong>: one line per machine or site. By{' '}
        <strong>time</strong>: for example one line per hour of the day. By <strong>value</strong>: one line per range of
        values. With no group, everything becomes one line.
      </p>
    ),
    example: (
      <p>
        Group <code>plant.power</code> by the tag <code>meter</code> to see M1 and M2 as two lines.
      </p>
    ),
    doc: 'guides/query-explorer/#group-by',
  },
  queryAggregators: {
    title: 'Aggregators',
    body: (
      <p>
        Turn many readings into fewer, more useful numbers. They run from top to bottom, each on the result of the one
        above, so the order matters.
      </p>
    ),
    example: (
      <p>
        <strong>Average, every 1 hour</strong> turns 40, 50, 60 in one hour into 50. Add <strong>Scale × 0.001</strong>{' '}
        below it to show watts as kilowatts.
      </p>
    ),
    doc: 'guides/query-explorer/#aggregators',
  },
  queryTimes: {
    title: 'Query time and response time',
    body: (
      <>
        <p>
          <strong>Query time</strong> is the work on the server: reading the points and running the aggregators.
        </p>
        <p>
          <strong>Response time</strong> is what you wait, from pressing Run query until the result is on the screen. It
          adds sending the points to your browser, reading them there and drawing the chart. Point at it to see the parts.
        </p>
      </>
    ),
    example: (
      <p>
        Hundreds of thousands of raw points can have a short query time and a long response time. An average per hour
        sends far fewer points, so the response comes much sooner.
      </p>
    ),
    doc: 'guides/query-explorer/#query-time-and-response-time',
  },
  queryAcross: {
    title: 'Across series',
    body: (
      <>
        <p>
          First the aggregators run on <strong>each series</strong> on its own (along time, horizontal). Then this step
          combines the results of <strong>all series</strong> in each time slot (vertical). With a tag group, it does so
          inside each group.
        </p>
        <p>
          <strong>Off</strong> mixes the readings of all series first, as KairosDB does. Sum and count then grow with
          the number of readings, and minimum and maximum are single readings.
        </p>
      </>
    ),
    example: (
      <p>
        Three tanks average 20, 30 and 50 in one hour. Across series: minimum <strong>20</strong>, maximum{' '}
        <strong>50</strong>, average <strong>33.33</strong>, sum <strong>100</strong>.
      </p>
    ),
    doc: 'guides/across-series/#the-two-steps',
  },
  queryTwaBetween: {
    title: 'Between two readings',
    body: (
      <>
        <p>A time-weighted average needs to know what the value did between two readings.</p>
        <p>
          <strong>Straight line</strong>: it moved evenly from one to the next. Use it for temperature, level or
          pressure, and for swinging door. <strong>Steps</strong>: it stayed until the next reading. Use it for
          set points and on/off signals, and for deadband.
        </p>
      </>
    ),
    example: (
      <p>
        A set point is 60 for 50 minutes, then 90 for 10. Only the two changes are stored. <strong>Steps</strong>{' '}
        gives 65, which is right. A plain average gives 75.
      </p>
    ),
    doc: 'guides/compression/#averages-of-compressed-data',
  },
  queryTags: {
    title: 'Tags',
    body: (
      <p>
        A filter: only series with these tag values are read. Several values of one tag mean “any of these”; several tags
        must all match.
      </p>
    ),
    example: (
      <p>
        <code>meter</code> = M1 shows only that meter. Add <code>site</code> = pune to leave out an M1 at another site.
      </p>
    ),
    doc: 'guides/query-explorer/#tags',
  },

  // ---- Jobs
  jobs: {
    title: 'Jobs',
    body: <p>Long work that runs in the background: exports, imports, backups and compression. You can leave the page.</p>,
    doc: 'api/jobs/',
  },
  jobExport: {
    title: 'Export data',
    body: (
      <p>
        Writes metrics to a file. <strong>JSON lines</strong> to move data to another KairoX or KairosDB,{' '}
        <strong>CSV</strong> for a spreadsheet, <strong>Parquet</strong> for analysis tools such as Python or Spark. Events and alarms go to a second file, with all
        their details. They need the KairoX Events add-on.
      </p>
    ),
    example: (
      <p>
        <code>boiler.*</code> exports every metric that starts with “boiler.”, and <code>boiler01</code> under streams
        every event and alarm step of that stream.
      </p>
    ),
    doc: 'api/jobs/#export',
  },
  jobImport: {
    title: 'Import data',
    body: (
      <p>
        Loads values from a file. A <strong>dry run</strong> checks the file and counts the values without storing
        anything, so start with that. Importing the same file twice does not make duplicates. Files of events are
        recognized by themselves.
      </p>
    ),
    example: (
      <p>
        A CSV needs at least the columns <code>metric</code>, <code>timestamp</code> (milliseconds) and{' '}
        <code>value</code>.
      </p>
    ),
    doc: 'api/jobs/#import',
  },
  jobKairosDb: {
    title: 'Import from KairosDB',
    body: (
      <p>
        Copies the data straight out of an existing KairosDB's Cassandra keyspace. KairosDB can keep running, but values
        it receives after a series was read are not copied, so point your writers at KairoX first.
      </p>
    ),
    doc: 'api/jobs/#import-from-kairosdb',
  },
  jobSchedules: {
    title: 'Schedules',
    body: <p>Repeats a backup or export every so many hours. A run missed while the server was off is skipped. The switch pauses a schedule without deleting it.</p>,
    example: <p>Every 24 hours, export the last 24 hours: one file per day.</p>,
    doc: 'api/jobs/#schedules',
  },
  jobBackup: {
    title: 'Backup and restore',
    body: (
      <p>
        Saves users, API keys and access rules in one encrypted file, and the config file if you want it. It does not hold your measurements; those
        are under Database snapshots. Keep the passphrase safe: without it the file cannot be opened.
      </p>
    ),
    doc: 'api/jobs/#configuration-and-security-backup',
  },
  jobSnapshots: {
    title: 'Database snapshots',
    body: (
      <p>
        Saves all measurements, roll-ups and assets in one file. When you restore, <strong>merge</strong> puts the saved
        values back and keeps newer ones; <strong>replace</strong> empties the database first. Users and API keys are not
        in it; those are under Backup and restore.
      </p>
    ),
    doc: 'api/jobs/#database-snapshots',
  },
  jobPack: {
    title: 'Compress stored history',
    body: (
      <p>
        Packs old data tighter on disk. Every value stays exactly the same. This is different from the rules under Assets,
        Compression, which skip values. The switch at the top does it once a day by itself; new installations start with
        it on.
      </p>
    ),
    example: <p>“Only hours older than 24” leaves the last day alone and packs everything before it.</p>,
    doc: 'api/jobs/#compress-stored-history',
  },

  // ---- Cluster
  cluster: {
    title: 'Cluster',
    body: (
      <p>
        Several KairoX servers working as one. They share the incoming data, any of them can answer a query, and the
        others take over when one stops.
      </p>
    ),
    doc: 'install/cluster-setup/',
  },
  clusterServers: {
    title: 'Servers and roles',
    body: (
      <p>
        The role says what a server does. <strong>all</strong> does everything and is right for most clusters. The other
        roles split the work between servers in a large one.
      </p>
    ),
    doc: 'install/cluster/#roles',
  },
  clusterSync: {
    title: 'Sync',
    body: (
      <p>
        A server is in sync when it is connected, has stored everything it received, and its clock agrees with this one.
        If only the clock is off, set up NTP on that server.
      </p>
    ),
    doc: 'install/cluster/#watch-it',
  },
  clusterShards: {
    title: 'Shards',
    body: (
      <p>
        How the work is divided. Every series falls into one of 4,096 boxes, called shards, and each shard belongs to one
        server. When a server joins or stops, shards move by themselves; there is nothing to set.
      </p>
    ),
    example: <p>With 4 equal servers each has about 1,024 shards, a quarter of the series.</p>,
    doc: 'architecture/scaling/#sharding',
  },
  clusterStorage: {
    title: 'Storage and copies',
    body: (
      <p>
        How many servers keep a copy of every value. More copies survive a failure but take more disk. With three or more
        servers, 3 copies let one fail while everything keeps working.
      </p>
    ),
    example: <p>3 servers with 1 TB each and 3 copies hold 1 TB of data. With 1 copy they hold 3 TB, but losing a server loses its part.</p>,
    doc: 'install/cluster-setup/#5-choose-how-many-copies-to-keep',
  },
  clusterAdd: {
    title: 'Add a server',
    body: (
      <p>
        This server shows a join key. Type it on the new server under Cluster, Join a cluster. A key works for one server
        and for 15 minutes.
      </p>
    ),
    doc: 'install/cluster-setup/#1-start-a-cluster-on-the-first-server',
  },
  clusterJoin: {
    title: 'Join a cluster',
    body: (
      <p>
        Choose the cluster, then type the key it shows under Cluster, Add a server. This server starts empty in the
        cluster; data it stored on its own is set aside on its disk and is not part of the cluster.
      </p>
    ),
    doc: 'install/cluster-setup/#2-choose-the-cluster-on-the-new-server',
  },

  monitor: {
    title: 'Alerts',
    body: (
      <p>
        A rule watches one reading. When it stays over its limit for the set time, the alert is <strong>firing</strong>.{' '}
        <strong>Acknowledge</strong> it to say you have seen it. It is <strong>resolved</strong> by itself once the
        reading is back under the limit.
      </p>
    ),
    example: <p>“Disk above 85 % for 1 minute” fires at 86 %, not for a jump of a few seconds.</p>,
    doc: 'api/monitoring/#alerts-in-the-app-kairox-extension',
  },

  // ---- Security
  security: {
    title: 'Access mode',
    body: (
      <p>
        Who needs to sign in to read or write data. <strong>Passwordless</strong>: nobody. <strong>Mixed</strong>: only
        for metrics named by an access rule. <strong>Authenticated</strong>: everyone, always. These pages need an
        administrator in every mode.
      </p>
    ),
    doc: 'security/overview/#access-modes',
  },
  securityUsers: {
    title: 'Users',
    body: <p>One account per person, so the audit log shows who did what. Programs should use an API key instead.</p>,
    doc: 'security/acl/#users',
  },
  securityGroups: {
    title: 'Groups',
    body: <p>Give access to the group once, and every member has it.</p>,
    example: <p>A group “operators” may read line1.*. Someone new starts: add them to the group and they are done.</p>,
    doc: 'security/acl/#groups',
  },
  securityRules: {
    title: 'Metric access',
    body: (
      <p>
        A rule says who may read or write which metrics. Rules only give access, never take it away, so a person may do
        everything their own rules and their groups' rules allow together.
      </p>
    ),
    example: (
      <p>
        Group operators, metrics <code>plant1.*</code>, may read: they see plant 1 and cannot change it.
      </p>
    ),
    doc: 'security/acl/#rules',
  },
  securityKeys: {
    title: 'API keys',
    body: (
      <p>
        A password for a program. Make one key per program and give it only what it needs; then you can revoke one without
        stopping the others.
      </p>
    ),
    example: <p>A data collector on line 1 only needs to write. A dashboard only needs to read.</p>,
    doc: 'security/api-keys/#create-a-key',
  },
  connectorRequests: {
    title: 'Connectors asking for access',
    body: (
      <p>
        A connector found this server and asks for a key. Compare the code with the one the connector shows, then accept.
        The connector gets its key by itself. A request ends after 15 minutes.
      </p>
    ),
    example: (
      <p>
        The OPC UA connector <em>kolkata-1</em> shows <code>K7M-2QX</code> and so does this page: press Accept, and it may
        write <code>acme.kolkata.*</code>.
      </p>
    ),
    doc: 'security/api-keys/#connectors-that-ask',
  },
  securityCertificates: {
    title: 'Client certificates',
    body: (
      <p>
        Signing in with a certificate file instead of a password. Most sites do not need this; it is for plants that
        already issue certificates to machines and people.
      </p>
    ),
    doc: 'api/auth/#client-certificates',
  },
  securityLimits: {
    title: 'Limits',
    body: (
      <p>Stops one user or program from slowing down everybody else. Nothing is limited until you set a value.</p>
    ),
    example: <p>Limit a reporting tool to 2 queries at once. Its third query is refused until one has finished.</p>,
    doc: 'api/auth/#limits',
  },
  securityAudit: {
    title: 'Audit log',
    body: <p>A list of who changed what and when, including sign-ins and refused requests.</p>,
    doc: 'security/audit/#what-an-event-holds',
  },
  settings: {
    title: 'Settings',
    body: (
      <p>
        Every setting has its explanation next to it and a default that suits most installations. Some need a restart;
        the page tells you which. The docs list every setting with its name in the config file.
      </p>
    ),
    doc: 'reference/configuration/',
  },
  beastMode: {
    title: 'Beast mode',
    body: (
      <p>
        Long queries use every CPU core and run one after the other. Short queries do not wait for them. Off by default.
        In a cluster, one switch turns it on for every server.
      </p>
    ),
    example: <p>A chart of the last four years: turn it on. Mostly charts of today: you do not need it.</p>,
    doc: 'guides/beast-mode/',
  },
  // ---- Events
  events: {
    title: 'Events',
    body: (
      <p>
        Things that happened, one line each: an operator changed a setpoint, a pump started, somebody signed in.
        Connectors push them. KairoX keeps them and never makes any itself.
        Each one is also a point of the metric <code>events</code>, so you can chart them on the Query page.
      </p>
    ),
    example: (
      <p>
        08:30:00, <code>Area1.TIC101</code>, “Setpoint changed”, by asha at station OS1.
      </p>
    ),
    doc: 'guides/events/',
  },
  alarms: {
    title: 'Open alarms',
    body: (
      <p>
        Alarms that are active now, or that ended and nobody acknowledged. The control system raises and acknowledges
        them, and a connector reports each step. KairoX only keeps the record: nothing on this page changes the plant.
      </p>
    ),
    example: (
      <p>
        “Steam temperature very high” cleared at 08:42, but nobody acknowledged it. It stays here until somebody does,
        in the control system.
      </p>
    ),
    doc: 'guides/alarms/',
  },
  alarmSetAside: {
    title: 'Set aside',
    body: (
      <p>
        Operators can silence an alarm for a while (shelved), a rule can hide it (suppressed), or it is out of service
        for repair. They are hidden here at first, as on most operator screens.
      </p>
    ),
    example: <p>A level sensor is being replaced and its alarm was shelved for the shift: turn this on to see it.</p>,
    doc: 'guides/alarms/#the-alarms-page',
  },
  alarmHistory: {
    title: 'The last 30 days',
    body: (
      <p>
        Each time this alarm was active: how long, and how long it took until somebody acknowledged it. Below that is
        every step as it was reported.
      </p>
    ),
    example: <p>Active 12 min, acknowledged after 1 min 30 s by asha.</p>,
    doc: 'guides/alarms/#one-alarm',
  },
  queryEvents: {
    title: 'Events on the chart',
    body: (
      <p>
        Shows what happened while the values changed: a line for each event in the period of the chart. Point at a line
        to read it, and click it for everything that was sent. The switch only changes what you see.
      </p>
    ),
    example: (
      <p>
        The temperature rises at 08:30. The line there says “Setpoint changed to 412.5”, by asha.
      </p>
    ),
    doc: 'guides/events/#events-on-a-chart',
  },
  eventSeverity: {
    title: 'Severity',
    body: <p>How serious an event is, from 1 to 1000, as the sender said. This shows events at or above your number.</p>,
    example: <p>Type 500 to hide routine messages and see only the more serious ones.</p>,
    doc: 'guides/events/#find-events',
  },
  eventStreams: {
    title: 'Streams and how long they are kept',
    body: (
      <p>
        A stream is a named group of events, usually one per plant or control system. It appears with its first event.
        Events are kept for ever unless you set a number of days. Older ones are then deleted, a whole day at a time.
      </p>
    ),
    example: <p>Keep “dcs1” for 1,825 days (5 years), and “logins” for 90.</p>,
    doc: 'guides/events/#how-long-events-are-kept',
  },
  eventsAddon: {
    title: 'The KairoX Events add-on',
    body: (
      <p>
        Saving events is optional. It runs as a second container beside KairoX and uses the same database. Removing it
        does not delete any event: install it again and they are all there.
      </p>
    ),
    doc: 'guides/events/#install-the-add-on',
  },
  eventsVersion: {
    title: 'Version',
    body: (
      <p>
        <code>latest</code> takes the newest release. If a new version does not start, the one before it runs again.
      </p>
    ),
    example: (
      <p>
        A server without internet: load the image file with <code>docker load</code>, then type its version here.
      </p>
    ),
    doc: 'guides/events/#a-server-without-internet',
  },
  eventsBuffer: {
    title: 'Disk space for new events',
    body: (
      <p>
        New events are first written to this server’s disk, and wait there while the database is down. When this space is
        full, senders are told to try again later.
      </p>
    ),
    example: <p>2,048 MB holds several million small events.</p>,
    doc: 'guides/events/#when-something-fails',
  },
} satisfies Record<string, HelpText>

export type HelpTopic = keyof typeof topics
export const HELP: Record<HelpTopic, HelpText> = topics
