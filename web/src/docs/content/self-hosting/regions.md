---
summary: Run checks from another place, a runner host in another Hetzner location or at another provider, and what its traffic costs.
---

A region is a location in ferricheck with runner hosts of its own: checks
run from there, and only the location's key leaves the control plane. The
control plane stays where it is. Facts below are Hetzner's as of November
2026; check the linked pages before you buy, since types and prices move.

## Where Hetzner can put it

Hetzner Cloud has locations in three network zones
([locations](https://docs.hetzner.com/cloud/general/locations/)):

- `eu-central`: Falkenstein (`fsn1`), Nuremberg (`nbg1`), Helsinki
  (`hel1`). Every server family, the Arm CAX types among them.
- `us-east`, Ashburn (`ash`), and `us-west`, Hillsboro (`hil`): shared and
  dedicated AMD only, so x86 CPX types and no Arm.
- `ap-southeast`, Singapore (`sin`): shared and dedicated AMD only.

The job image and the runner image are published for amd64 and arm64, so
an x86 runner host in the US or Singapore runs the same release as the Arm
hosts in Europe; the cloud-init and the runner template are the same.

## What a runner costs there

From Hetzner's
[Regular Performance](https://www.hetzner.com/cloud/regular-performance/)
and [Cost-Optimized](https://www.hetzner.com/cloud/cost-optimized/) pages,
excluding VAT, with the traffic each includes:

- Europe: a CAX11 (2 Arm vCPUs, 4 GB) €6.49 with 20 TB.
- US: a CPX11 (2 vCPUs, 2 GB) €17.99 with 1 TB; a CPX21 (3 vCPUs, 4 GB)
  €32.49 with 2 TB.
- Singapore: a CPX12 (1 vCPU, 2 GB) €15.99 with 0.5 TB; a CPX22 (2 vCPUs,
  4 GB) €26.99 with 1 TB.
- Traffic past the included volume: €1.00 a TB in Europe and the US,
  €7.40 a TB in Singapore.

Two browser slots at 1 GiB each want 4 GB, so the like-for-like runner is
a CPX21 in the US and a CPX22 in Singapore.

## Its traffic

Hetzner bills outgoing traffic only; incoming traffic, and traffic between
servers of one network zone, is free, while traffic between zones counts
as outgoing ([billing FAQ](https://docs.hetzner.com/cloud/billing/faq/)).
For a runner that means:

- What a browser check downloads (the pages it visits) is incoming, and
  free.
- Its artifacts go to the Object Storage bucket in Europe, which is
  outgoing from the runner. A passing browser check with the default
  capture uploads a 17 KB result; one that keeps a trace and a screenshot
  uploads about 1.2 MB a run, and a video several more.
- Its claims, heartbeats and results to the control plane are small.

A check every minute that keeps a trace on every run is about 52 GB a
month, so 1 TB carries about 19 of them, and 0.5 TB in Singapore about 9;
with traces only on failure, the same 1 TB carries well over a thousand.
Set capture by location where traffic is dear, and watch the server's
traffic graph in the Cloud Console for the first weeks.

## Another provider

Any Linux host with Docker 27 or newer runs `deploy/hetzner/cloud-init.yaml`
as it is, or `deploy/compose/runner.yaml` by hand (Deploying). Check its
traffic terms as above, that it allows outgoing connections to arbitrary
sites (some block SMTP; the runner needs only HTTPS), and that its
addresses are not already on block lists (Deploy on Hetzner, Before
launch).

## Adding it

1. As staff, under Locations, add a public location for the region (its
   name and region are what customers pick) and make a key on its Keys
   tab. Put the key in 1Password as a field of its own.
2. Make the host from the runner user data, with the runner firewall, in
   the region's location:

   ```bash
   hcloud server create --name ferricheck-runner-ash --type cpx21 --image ubuntu-24.04 --location ash \
     --ssh-key ops --firewall ferricheck-runner --user-data-from-file runner.yaml
   ```

3. Copy `runner.env.op` for it with the new key's field, log the host in to
   ghcr.io, and deploy the version the control plane runs:

   ```bash
   deploy/hetzner/deploy ferricheck-runner-ash <version> runner-ash.env.op
   ```

4. Check the location's page shows the runner online, then run the
   pre-launch reputation check from it before making it public.

Upgrades reach it with the others: deploy the control plane first, then
every runner host.
