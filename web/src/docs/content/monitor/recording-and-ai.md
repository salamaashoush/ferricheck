---
summary: Make a browser check by recording a journey in a remote browser, or by describing it and letting AI write it.
---

A browser check can start from a script you write, a journey you record, or a goal you describe.

## Record a journey

**Record a journey** opens a browser on a location's runner and shows it live. Click and type through the journey as a user would; each step becomes a line of the script, with locators chosen as Playwright's code generator chooses them. Values you type into fields marked secret stay out of the steps, the replay and the viewers, and become the project's secrets when you save. **Use as check** turns the recording into a browser check you can edit before saving.

## Write one with AI

**Write one with AI** takes a goal in a sentence ("sign in, add a shirt to the cart and reach checkout") and the address to start from. A model drives a browser to explore the journey, writes a script, and runs it until it passes; the draft's page shows its progress and the browser as it works. The result is a plain browser check: the model never runs in a scheduled run.

On a self-hosted install, drafts and failure diagnosis need a model key in the control plane's configuration; without one, both are switched off.
