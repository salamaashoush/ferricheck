# Before and after

Every route of the web app, captured with ferridriver at 1440x900 and
390x844 in light and dark: `before/` at 57b5a15, `after/` once every route
was on the design system. Both used the demo organization (seven checks, two
open incidents, one status page, one maintenance window, one failed AI
draft). The after captures have a few more hours of run history, so charts
hold more bars; the layouts are what changed.

File names are `<route>--<desktop|mobile>-<light|dark>.webp`. The admin
route shows the not-found state because the demo user is not staff.

## Contact sheets

Each sheet pairs the first screen of every route, before on the left and
after on the right.

- Desktop, light: [1](sheet-desktop-light-1.webp), [2](sheet-desktop-light-2.webp), [3](sheet-desktop-light-3.webp)
- Desktop, dark: [1](sheet-desktop-dark-1.webp), [2](sheet-desktop-dark-2.webp), [3](sheet-desktop-dark-3.webp)
- Mobile, light: [1](sheet-mobile-light-1.webp), [2](sheet-mobile-light-2.webp)
- Mobile, dark: [1](sheet-mobile-dark-1.webp), [2](sheet-mobile-dark-2.webp)

## Measured

The audit's measurements, taken again on the after state:

- Horizontal overflow at 390px: none on any route (before: up to 402px on
  check detail, 142px on the status page editor, 106px on checks).
- Title left edge: 268px on every app page and 488px on every settings page
  (before: 288, 368, 432 or 496 depending on the page).
- Table header: 12px, 32px tall on every table (before: 14px in full
  foreground, 40px).
- Table rows: 40px, 32px in compact history tables, 44px where a row carries
  a second line (before: 37, 39, 49, 53 and 63px).
