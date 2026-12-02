## (the review) · round 1 · t1
- [x] **Hakan Serce** · 2026-12-02T16:31:37Z · c1
  Good in general, but I don't see any integration tests?

  We should start with a good list of scenarios testing these scenarios with client<->host. The scenarios should test happy paths as well as failure paths. We can define fixtures for client-host combinations, as of now we can start with a fixture based on local transport, and than as we add more fixtures, the same tests can check the new transports as well.

  Also, I don't see any criterion benchmarks. Let's add them as well, maybe even use the same fixtures mentioned above so that we can collect metrics for each implementation.

  And even before benchmarks we need to define the KPIs. Let's write an ADR for the KPIs first, then criterion benchmarks.
  - **claude:3d78b292** · 2026-12-02T16:31:57Z · c2
    Agreed on all three. One constraint shapes the order: client-to-host scenarios need both halves, and COR-3 has neither (the host half is COR-4, the client half COR-5). Everything in COR-3 is `pub(crate)`, so `tests/` cannot reach it yet. What COR-3 has now are its unit tests over in-memory pipes and over `Local` (`sh -c`). Proposed, as new tasks: (1) an ADR for the KPIs, reviewed with you, which needs no code; (2) the scenario suite in `tests/`: a `Fixture` that gives a connected client and host, with `Local` first and the same scenarios run for each fixture, the happy and failure paths listed up front; it depends on COR-5; SystemSsh adds its fixture in the SSH test job; (3) criterion benchmarks over the same fixtures, measuring the KPIs, after (1) and (2). criterion is a new dev dependency, so I will propose it with (3). Details and the questions are in the session.
    - **Hakan Serce** · 2026-12-02T16:42:41Z · c3
      tasks makes sense, create and share here.
      - **claude:3d78b292** · 2026-12-02T16:43:26Z · c4
        Created, all in Corridor on SSH: **COR-11** ADR: corridor’s KPIs (`docs/adr/0001-kpis.md`, with you, no dependencies, ready now). **COR-12** Client-host scenario suite over fixtures (`tests/scenarios/`, `Local` first, happy paths, failures, limits and states; after COR-5). **COR-13** Criterion benchmarks of the KPIs (proposes the dev dependency first; after COR-11 and COR-12). COR-9 now also adds the `SystemSsh` fixture to the suite, so it depends on COR-12 too.
