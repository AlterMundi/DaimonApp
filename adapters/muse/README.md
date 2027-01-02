# Muse

Conversations on Muse run through the core's adapter
([`adapters/acp-contract`](../acp-contract)). This directory has a tool for them
and the operational appendix that follows a standing identity
(`identity-first/`).

## 3D models and pictures

Muse Code 1.4.28 offers its `image_generation` and `asset_generation` (Meta
3D) tools to a headless `muse exec` run on the subscription, but a
`muse serve` MSP host withholds both: its recorded toolset has neither, and
a 3D request falls back to procedural geometry. The stdio MCP server `muse_3d`
(`generation-mcp.mjs`) offers them to a conversation on Muse. Its `generate_3d_model` runs one
bounded `muse exec` in the topic workspace with the profile's binary, home
and model (concept image first, then one model; Nano on every plan, Pro on
higher plans). `check_3d_job` runs `status` or `download` for an earlier
job ID instead of generating again.

Every job the service accepted is appended to
`<workspace>/.muse-3d-jobs.jsonl` (`daimon-gateway.muse-3d-job/v1`) with its
job ID, variant, package paths and digests, also when its files did not
arrive. The core's adapter
gives each package saved during a turn back as its files.

A picture of the workspace can be given as `image_path`; the 3D skill's cleanup pass turns
it into a render before the model is made.
