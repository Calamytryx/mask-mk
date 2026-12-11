# mask.mk Product Independence and Feature Roadmap

## Purpose

Develop mask.mk into a distinctive, privacy-first live-performance tool for expressive avatars—not merely a Minecraft-skin face tracker. This roadmap retains all 28 proposed ideas and groups them into phases so the product can evolve coherently.

This is a proposal for review, not authorization to begin implementation. Phase order is a recommendation; features can be reprioritized after review.

## Guiding principles

- **Distinct identity:** Build around live performance, flexible inputs, and creator workflows, with an original visual language and product vocabulary.
- **Privacy by default:** Keep tracking local where practical, make data flows visible, and require explicit user action before exporting or sharing data.
- **Composable inputs and outputs:** Avoid making one camera, avatar style, or streaming platform a prerequisite.
- **Accessible and reliable:** Make useful operation possible without face tracking and make setup failures understandable.
- **Incremental delivery:** Ship usable slices, with a clear completion check for each phase.

## Phase 0 — Establish a clean foundation

**Goal:** Confirm what can be built on, define the product identity, and avoid carrying forward unclear rights or accidental dependencies.

- Inventory existing code, assets, fonts, models, and other bundled materials, recording their origins and applicable licences.
- Resolve permission and licence questions for inherited code and assets before redistribution. Where rights are unclear, plan an independently implemented replacement rather than assuming that a rebrand or new features are sufficient.
- Define the intended audience and product promise: a privacy-first live-performance tool for expressive pixel avatars.
- Create original naming, interface direction, avatar conventions, and visual design. Identify Minecraft-specific assumptions that should remain optional or be replaced.
- Document current behavior and establish baseline checks for startup, tracking, OBS overlay, phone pairing, and offline operation.

**Completion check:** The team can identify the rights and origin of shipped materials, has a documented product direction, and knows which existing behaviors must remain compatible.

## Phase 1 — Make the tool usable by more people

**Goal:** Remove camera tracking as a single point of entry and make setup dependable.

- **Camera-optional controls (#1):** Provide keyboard, controller, audio, and hotkey-driven avatar control.
- **Accessibility-first control (#3):** Add configurable alternatives such as toggles, dwell, and one-button controls.
- **One-click setup check (#14):** Test camera, lighting, framing, microphone, and overlay connectivity; report actionable next steps.
- **Lighting calibration (#15):** Help users tune for dim rooms, backlighting, glasses, and different cameras.
- **Tracking presets (#16):** Provide starting points such as “quiet face,” “big reactions,” and “limited movement.”
- **On-screen status cues (#11):** Optionally show microphone mute, tracking loss, or phone disconnection.
- **Low-spec mode (#4):** Offer performance settings suitable for older laptops and integrated graphics.

**Completion check:** A new user can reach a working avatar without relying on undocumented setup, and can operate it without face tracking.

## Phase 2 — Build a recognizable performance experience

**Goal:** Make the avatar feel like a controllable character with a distinct personality.

- **Pixel performer positioning (#2):** Optimize the experience for a compact, readable on-stream character.
- **Expression sequencer (#6):** Create and play timed expression routines for intros, reactions, and outros.
- **Gesture-to-action mappings (#7):** Map supported gestures to OBS hotkeys, sound cues, and scene actions.
- **Voice-driven character acting (#8):** Use configurable speaking state, volume, and pitch range to drive reactions.
- **Idle personality system (#9):** Support selectable subtle idle behaviors.
- **Performance controls (#12):** Add hold-pose and quick behavior modes such as calm, energetic, and silly.
- **Custom visual language (#28):** Develop original avatar conventions, interface design, and terminology; make Minecraft-style assets or formats optional rather than defining the whole product.
- **Undoable editor (#17):** Add undo/redo, face-part layers, and before/after preview to the avatar editor.

**Completion check:** Users can create and perform a recognizable character without needing to reproduce the original project's visual identity or workflow.

## Phase 3 — Fit naturally into creator workflows

**Goal:** Reduce friction during setup, rehearsals, and live streams.

- **Scene profiles (#13):** Save avatar, tracking, and hotkey settings per OBS scene or stream format.
- **Stream-event reactions (#10):** Trigger expressions from follows, subscriptions, donations, and chat commands through a simple event interface.
- **Overlay layout editor (#26):** Configure placement, scale, and safe areas for different stream layouts.
- **Stream-safe updates (#19):** Let users defer updates and avoid disruptive setup changes during a live session.
- **Shareable settings bundles (#18):** Export and import profiles without requiring accounts or uploading camera data.
- **Diagnostics export (#20):** Generate a user-controlled support report containing relevant versions and settings, excluding camera footage by default.

**Completion check:** A creator can configure a stream setup once, reuse it, and troubleshoot common problems without exposing private tracking data.

## Phase 4 — Open the product to more devices and creators

**Goal:** Make mask.mk adaptable beyond one avatar source, one operator, or one app.

- **Interchangeable inputs (#24):** Treat camera, phone, audio, keyboard, and future trackers as swappable input sources.
- **Documented control protocol (#21):** Let other applications send documented avatar states and events without depending on the mask.mk interface.
- **Plugin or preset ecosystem (#22):** Support independently created reactions, themes, and control mappings with clear compatibility boundaries.
- **Multi-avatar scenes (#23):** Support co-host or guest avatars while keeping each person's input separate.
- **Replayable test input (#25):** Provide synthetic or explicitly selected sample input for testing without a live camera.

**Completion check:** An external developer can integrate through documented interfaces, and multi-input or multi-avatar configurations remain understandable and controllable.

## Phase 5 — Make the promise visible and sustainable

**Goal:** Turn privacy and performance into product qualities users can verify.

- **No-account, local-first promise (#5):** Keep offline use practical, explain where data is processed, and make any network activity explicit.
- **Latency and performance meter (#27):** Show tracking delay and frame rate so users can make informed tradeoffs.
- Review every phase against the product's privacy, accessibility, low-spec, and original-identity goals.
- Publish user-facing documentation for privacy behavior, supported inputs, setup, and extension points.

**Completion check:** Users can understand the data flow, verify whether the app is operating locally, and diagnose performance without guesswork.

## Cross-phase requirements

- Preserve existing useful behavior where compatible with the new direction, including OBS output, phone pairing, and offline operation.
- Design network features so that users can tell what is exposed and when; do not make a network service silently available.
- Treat exported profiles and diagnostics as user-controlled data; document exactly what they contain.
- Keep optional integrations optional. The core avatar should remain usable without a plugin, account, or particular streaming service.
- Add focused tests and update documentation as each feature is implemented.

## Decisions for review

1. Is **privacy-first live-performance tool for expressive pixel avatars** the right product promise, or should the primary audience be narrower?
2. Should the roadmap retain Minecraft-style skins as a supported optional format, or plan to replace that format as well as the inherited implementation?
3. Should Phase 1 prioritize keyboard/controller/audio controls equally, or establish one non-camera control path first?
4. Should event integrations begin with OBS-compatible mechanisms, a generic local event interface, or both?
5. Are there features you want moved earlier or later, or any of the 28 ideas you no longer want included?
