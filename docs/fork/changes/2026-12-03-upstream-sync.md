# WordCraft incorporates upstream through `d885a9d9`

This merge brings in 975 commits since `2922fe56`, the upstream revision already in the fork. It takes upstream's roadmap and progress files as written and keeps the fork's GitHub Pages workflow and contributor configuration.

- The shared UI and file-service APIs now host the fork's Assistant, desktop invitations, participant presence and cloud document actions.
- Headless MCP requires both automation roots. A shared-document bridge authenticates with an invite and uses that participant's permissions. Desktop owner automation and the fork's HTTP gateway retain their existing roles.
- Collaboration changes carry Fit One Page state so room copies agree on the original settings and the result of applying or resetting the fit.
- Word document IDs are carried alongside the shared DOCX codec for the main body, comments, and section headers and footers. The shared model lacks a general ID field. Footnotes, endnotes and text boxes still need support in this adapter, as does the Flat OPC XML entry point.
