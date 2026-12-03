# WordCraft incorporates upstream through `1fd3163f`

This merge brings in 988 commits since `2922fe56`, the upstream revision already in the fork. It takes upstream's roadmap and progress files as written and keeps the fork's GitHub Pages workflow and contributor configuration.

- The shared UI and file-service APIs now host the fork's Assistant, desktop invitations, participant presence and cloud document actions.
- Headless MCP requires both automation roots. A shared-document bridge authenticates with an invite and uses that participant's permissions. Desktop owner automation and the fork's HTTP gateway retain their existing roles.
- The production Nightly signing source check runs in the upstream publishing repository. The fork's GitHub Pages workflow keeps its required deployment environment.
- Collaboration changes carry Fit One Page state so room copies agree on the original settings and the result of applying or resetting the fit.
- Word document IDs are carried alongside the shared DOCX codec for the main body, comments, section headers and footers, and notes referenced from the body. The shared model lacks a general ID field. Text boxes and the Flat OPC XML entry point still need support in this adapter.
