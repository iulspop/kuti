# Vision

> A software factory where human-led development and autonomous engineering are two modes of the same workstream.

## Why

Today, local development, cloud coding agents, and software factories are largely separate systems. Moving work between them often means recreating environments, transferring context, opening new agent conversations, or manually coordinating the next step.

Developers should not have to choose between using their own computers and benefiting from autonomous cloud execution. Owned hardware offers inexpensive interactive compute; cloud infrastructure offers convenience, elasticity, and event-driven execution while the developer is away. Both should be first-class execution environments.

The goal is to make ongoing software work portable, persistent, and progressively automatable without sacrificing developer control or harness choice.

## The experience

A developer creates a workspace, adds one or more repositories, and starts an agent thread through their preferred harness: Claude Code, Codex, Mastra Code, or another supported tool. They work interactively through Rex, using a reproducible Linux environment on their own machine or in the cloud.

When they open a pull request, they can promote the existing thread into a persistent, event-driven agent (a **Dot**). The Dot subscribes to GitHub review events. When feedback arrives, it wakes the workspace, resumes the original thread, implements appropriate changes, runs tests, pushes commits, replies to reviewers, and goes back to sleep. The developer can reclaim the workspace and conversation locally at any point, subject to a safe handoff, and delegate it again when ready.

The same mechanism extends to a complete software factory. A Linear issue can initiate a workstream that proceeds through triage, planning, implementation, testing, pull requests, and review. Humans can intervene at any stage, continue in their preferred harness, and return ownership to the factory without starting over.

Agents and humans share access to relevant organizational context: ADRs, product requirements, meeting decisions, engineering conventions, and previous work.

## Principles

- **Compute neutrality.** Local and cloud execution are both first-class. Placement is a policy decision, not part of workspace identity.
- **Cost consciousness.** Make use of owned hardware and avoid mandatory recurring infrastructure costs where practical. Cloud compute should sleep when idle; budgets and spending should be visible.
- **Workspace-centric.** A workspace represents a workstream, not a single repository, machine, or conversation. It may contain multiple repositories, services, and threads.
- **Harness independence.** Developers choose their coding harness. The runtime manages thread creation and lifecycle; importing arbitrary pre-existing threads or translating conversations between harnesses is not a requirement.
- **Continuity.** Preserve repository state, uncommitted changes, native agent history, and relevant development state across execution environments.
- **Reversible autonomy.** A human can delegate a thread to the factory and reclaim it. Automation is a capability of existing work, not a separate destination.
- **Shared context.** Organizational knowledge is accessible to interactive and autonomous agents alike, independently of harness choice.
- **Pragmatic safeguards.** Establish basic filesystem, credential, and network boundaries from the start. Add richer harness filtering, approvals, tracing, and governance incrementally.
- **Composition over reinvention.** Reuse existing interfaces, runtimes, harnesses, and orchestration primitives wherever they fit.

## Architecture

```text
  Linear / GitHub / schedules              Developer
             |                                 |
             v                                 v
  +---------------------------+           Rex / CLI
  | Factory layer (Mastra)    |                |
  | Signals, workflows, Dots  |<---------------+
  | SDLC stages, approvals    |                |
  +-------------+-------------+                |
                |                              |
                v                              v
  +---------------------------------------------------+
  |          Portable workspace runtime               |
  |                                                   |
  | Multi-repo files     Native agent threads          |
  | Nix / devenv        Mutable state                 |
  | Lifecycle           Snapshots / migration         |
  | Placement policy    Exclusive execution ownership |
  +-------------------------+-------------------------+
                            |
               +------------+------------+
               v                         v
  +------------------------+  +------------------------+
  | Local: OrbStack         |  | Cloud: Fly.io Sprites |
  | Rex Server              |  | Rex Server            |
  | Claude / Codex / Mastra |  | Claude / Codex / Mastra|
  | Development services    |  | Wake on demand        |
  +------------------------+  +------------------------+
               ^                         ^
               +---- Restricted access --+
                       Rex / Tailscale

  Cross-cutting services:
    Organizational context -> MCP / context API -> harnesses
    Durable coordination    -> signals, leases, run history
    Governance              -> capabilities, logs, budgets
```

### Core abstractions

| Concept | Responsibility |
| --- | --- |
| Workspace | Stable identity, multiple repositories, environment specification, and mutable state. |
| Thread | Persistent conversation belonging to a particular native harness. |
| Session | An active execution of a thread in a workspace. |
| Provider | Local or cloud execution backend. |
| Signal | A durable input from a human, webhook, schedule, or other agent. |
| Automation | Rules and policies that determine how signals initiate work. |
| Dot | A workspace and thread with ongoing responsibilities and signal subscriptions. |
| Factory | Workflows, stages, automations, and human approval policies. |
| Lease | Exclusive authority to mutate a workspace during execution. |
| Snapshot | A recoverable version of workspace and thread state. |

### Proposed technology stack

| Layer | Candidate |
| --- | --- |
| Human interface | Rex, CLI, Rex Lua actions |
| Private connectivity | Tailscale |
| Local execution | OrbStack Linux machines |
| Cloud execution | Fly.io Sprites |
| Reproducible environment | Nix / devenv |
| State transfer and recovery | Incremental synchronization (e.g. rsync), R2 snapshots |
| Durable coordination | Cloudflare Workers / Durable Objects; additional queues or workflows if needed |
| Factory orchestration | Mastra Factory, Workflows, Signals |
| Harness integration | Mastra SDK subagents where suitable, native adapters otherwise |
| Organizational context | Mastra Knowledge, Connect, MCP |
| Observability | Mastra and harness-specific instrumentation |

These are candidates, not verified integration commitments. Prefer open-source components and inexpensive hosting; avoid requiring a paid managed platform unless it demonstrably earns its cost.

### Workspace manager alternatives

- **Devsy** provisions Dev Container workspaces on OrbStack, SSH hosts, Kubernetes, and cloud VMs. It can move snapshots through an OCI registry, including uncommitted code. Snapshot creation is limited to local providers such as Docker and Podman and requires a single host bind mount. [Providers](https://devsy.sh/docs/managing-providers/manage-providers) · [Workspace snapshots](https://devsy.sh/docs/developing-in-workspaces/workspace-snapshots)
- **DevPod** uses Dev Containers and pluggable providers to create workspaces on local Docker, remote hosts, Kubernetes, or cloud VMs. It is a reference for the provider interface and workspace lifecycle. [DevPod overview](https://devpod.sh/docs/what-is-devpod) · [Provider model](https://devpod.sh/docs/managing-providers/what-are-providers)
- **Coder** manages persistent developer and agent workspaces through a self-hosted control plane and Terraform templates. It is a reference for centrally managed provisioning and lifecycle. [Coder docs](https://coder.com/docs) · [Workspace lifecycle](https://coder.com/docs/workspaces/workspace-lifecycle)
- **Hopsesh** moves native Claude Code and Codex sessions over SSH and remaps repository paths. Its documented multi-repository handoff leaves uncommitted files and unpushed commits on the source. [Hopsesh handoff](https://github.com/roeehrl/hopsesh#send-a-session-to-another-machine)
- **Dev Container Specification** gives tools a common `devcontainer.json` format for configuring development images, mounts, services, forwarded ports, and setup commands. It is a reference for portable environment definitions. [Specification](https://containers.dev/overview) · [Configuration reference](https://containers.dev/implementors/json_reference/)

Evaluate workspace managers against the Pixee round trip. Move a workspace with multiple repositories and uncommitted changes from OrbStack to a Sprite, resume the same Claude conversation, and bring the resulting work back.

## Factory integration

Mastra is a candidate for the factory layer: issue intake, workflow stages, signals, context, harness orchestration, and observability. The project should investigate adapting Mastra Factory before building equivalent infrastructure independently.

Our distinctive responsibility is the portable workspace runtime: execution placement, multi-repository persistence, system-managed native threads, migration, and reversible handoffs between humans and automation. Factory workflows should use this runtime rather than treating each stage as an unrelated disposable coding session.

Organizational context should be available through a harness-neutral interface such as MCP. Start with permission-scoped retrieval from Linear, Notion, GitHub, and meeting notes. Add indexing, freshness tracking, and curated shared knowledge as needed. Keep source provenance and distinguish company knowledge from individual thread history.

## Initial use cases

### 1. Interactive development and migration

Create a multi-repository workspace, start a system-managed native agent thread, and work through Rex. Move the workspace between local and cloud execution and resume the same thread without losing changes.

### 2. Promote a PR thread into a Dot

Subscribe the existing thread to review events. Queue and deduplicate feedback, resume the thread in the workspace, make authorized changes, test, push, and respond. Sleep between events. Allow the developer to reclaim and redelegate the same workstream.

### 3. Issue-to-PR factory

Accept a Linear issue and progress through triage, planning, implementation, testing, and review with configurable approval gates. Permit human takeover at any stage and resume the workflow from the resulting state. Merging and deployment remain explicitly authorized actions, not implicit agent privileges.

## Execution and safeguards

Promotion changes who initiates work; migration changes where it executes. These are independent of each other. An autonomous workspace may run locally or in the cloud, and an interactive workspace may do the same.

Migration should occur at safe boundaries: quiesce execution, persist state, prepare the destination, restore and verify it, transfer ownership, then resume. Retain a recoverable checkpoint until the handoff succeeds. Queue incoming signals during handoffs and reconcile external actions after failures. Do not attempt transparent live process or RAM migration initially.

Use scoped credentials, avoid unrestricted host mounts and host credential forwarding, and keep privileged runtime controls outside the agent's authority. Treat issue descriptions, review comments, retrieved documents, and repository content as untrusted inputs. Autonomous pushes and comments require bounded capabilities; logging alone is not a security boundary. Respect organizational permissions and policies for source code, transcripts, and cloud storage.

## Roadmap

1. **Portable runtime:** local and Sprite providers, multi-repository workspaces, Nix environments, state transfer, and Rex access.
2. **Thread continuity:** system-managed Claude Code threads, safe handoff, recovery, and additional harness adapters.
3. **Event-driven Dots:** durable signals, ownership coordination, PR responder, reclaim and redelegate.
4. **Factory:** Linear intake, configurable lifecycle stages, Mastra integration, and human intervention.
5. **Context and governance:** shared organizational knowledge, richer permissions, filtering, observability, and spending controls.

## Open questions

- Can Rex, Tailscale, Nix, and Sprite hibernation coexist without keeping idle compute awake?
- What native session state must each supported harness persist, and can interactive and programmatic execution reliably share it?
- Can Mastra Factory and its harness abstractions accommodate our workspace lifecycle, or should we compose lower-level primitives instead?
- Which state is portable across ARM64 and x86-64, and which dependencies or services must be rebuilt?
- How can execution leases, credentials, and external side effects be fenced and reconciled safely after failures?
- What are the actual costs, licensing constraints, and hosting requirements at personal and team scale?

## Success

A developer can put a task into Linear, let the factory work on it while their laptop is off, reclaim the same workspace and native agent conversation locally, make changes themselves, and delegate the remainder back to the factory. Organizational context is available throughout, compute is paid for only when needed where practical, and ownership of the work never depends on a particular harness or machine.
