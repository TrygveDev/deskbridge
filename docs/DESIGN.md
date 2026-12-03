# Deskbridge design direction

**Read:** a utility app, for people who use more than one computer, in a quiet native style. Dials: ENERGY 1 (calm), RHYTHM 2 (consistent, a few deliberate breaks), MOTION 2 (transitions that explain a change, no idle loops).

Deskbridge is a tool you look *through*: once connected, the other computer's screen is the content. The app should say what it needs to (who's connecting, whether it's working) and otherwise get out of the way.

## Decisions, and why

| Decision | Reason |
|---|---|
| Dark surfaces | The viewer sits over another computer's screen and often fullscreen; its chrome must not compete with that picture, and the home window matches it so the two read as one app. |
| Graphite neutrals, one cobalt accent (`#2E6FE6`) | Cobalt marks the single action that moves you forward on each screen (Continue, Allow, Connect on hover). Everything else is neutral, so the accent always means "this one". |
| Status colours only for states | Green online/ready, amber waiting, red error or "being viewed". Never decorative. |
| Solid-colour icon, bridge glyph | The bridge between two screens is the product's one identity motif. No gradient: a flat cobalt square reads at 16 px and doesn't look like every other app icon. |
| System font, sentence case | Native text rendering; labels in sentence case, never wide-tracked capitals. |
| Radius 6 / 10 / 14 | Controls, rows, panels. Hierarchy by size; nothing is a pill except switches. |
| Flat, borders not shadows | Elevation only for things that float above the window (menus, the approval window, the banner). |
| Icons only where they identify something | OS icons tell devices apart; window controls are icons by convention. No icon tiles next to every heading. |

## Motion

Every transition is a spring, critically damped (damping ratio 1.0, response 0.35 s): it settles without bouncing, because nothing in this app is thrown or flicked. Interruptible motion (the viewer's controls sliding in and out) uses a live spring that keeps its velocity when it changes direction.

| Motion | Purpose |
|---|---|
| Welcome steps slide in from the side you're moving toward (forward from the right, back from the left) | Where you are in a sequence |
| List rows settle in, one after the other | New devices arriving, so you notice them |
| Menus grow from their button | Which control opened them |
| Viewer controls slide up from the bottom edge | They live at the edge you point at to summon them |
| Spinner | Something is really in progress (installing, connecting, waiting for approval); stops when it's done |

No endless pulses or floats. Respect the OS "reduce motion" setting: transitions become instant.

## Copy

Plain, specific, no buzzwords, no em dashes. Buttons say what they do ("Set up this computer", "Install Tailscale", "Allow"). Claims are only what's measured or true today (Linux can connect but not yet be shared, and the app says so).
