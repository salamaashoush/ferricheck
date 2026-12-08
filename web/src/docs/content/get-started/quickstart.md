---
summary: Sign up, monitor an address, watch its first run, and get told when it fails.
---

## Create your account

Open ferricheck and choose **Sign up**, then use your email, or GitHub or Google where your install offers them. You name your organization, which holds your teammates and settings, and then its first project, which holds the checks. The project's short name (its slug) appears in every address and deploy file, so pick one you will keep: `storefront` rather than `test`.

## Monitor an address

Your new project opens on its overview with one field. Paste the address you want to watch and choose **Monitor**.

ferricheck creates an HTTP check that requests the address every five minutes and passes when it answers with a success status. With **Also track its Core Web Vitals every hour** ticked, it adds a performance check that loads the page in a browser once an hour.

The check's first run starts at once, at a location that is online. Its page shows the result within seconds: whether it passed, how long the response took, and from where.

{% callout title="A first run that fails" %}
A run that fails says why in one sentence: the connection was refused, the status was not a success, or the response took too long. Open the run for the request, the response and the timing of each hop. A site that refuses unknown traffic may need its firewall to allow the location's addresses.
{% /callout %}

## Hear when it fails

When a check keeps failing, ferricheck opens an incident. Until you route alerts anywhere else, every incident is emailed to the organization's owners and admins, which includes you.

To send them to Slack, Microsoft Teams, Discord, PagerDuty, a webhook or another email address, add a channel under {% app path="/[org]/alerts/channels" %}Alerts, then Channels{% /app %}, then a route saying which incidents go there.

## Bring your team

Under {% app path="/[org]/settings/members" %}Settings, then Members{% /app %}, invite people by email with a role: owners and admins manage the organization, members work in projects, viewers read, and guests reach only the projects they are given. An invitation can add the person to projects at once.

## Next

- Install the lean `ferricheck` CLI from GitHub Releases (`curl -fsSL https://raw.githubusercontent.com/salamaashoush/ferricheck/main/install.sh | sh`) or from this server's `/install.sh` — see [Monitoring from code](/docs/get-started/from-code). Enable shell completions with the `completions` subcommand (`zsh`, `bash`, `fish`, `powershell`, `elvish`) and keep the CLI up to date with `upgrade`.
- Build a check by hand with **New check**, which offers every kind and lets you run it before you save it.
- Record a journey in a browser with **Record a journey**, or describe one in a sentence with **Write a check with AI** and watch [the agent](/docs/monitor/agent) write it.
- Give an agent ferricheck's tools: [Quickstart with an agent](/docs/get-started/with-an-agent).
