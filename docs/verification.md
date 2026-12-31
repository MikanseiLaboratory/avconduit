# How each claim is checked

Every state in [`scope.md`](scope.md) is one of four things, and this page says which:

- **a test in this repository**, named below, that fails if the claim stops being true;
- **a check job in CI**, on both platforms;
- **an external run against a real peer**, recorded with its numbers, that this
  repository cannot repeat on its own;
- **nothing yet**, which is written down rather than implied.

## In this repository

| Claim | What proves it |
|---|---|
| A session carries a picture end to end | `session::tests::loopback_sends_and_receives_one_mid_grey_picture` |
| Audio travels with the picture | `session::tests::loopback_carries_audio_alongside_the_picture` |
| The source's timestamp reaches the caller for both media | `session::tests::loopback_sends_and_receives_one_mid_grey_picture`, `session::tests::loopback_carries_audio_alongside_the_picture` |
| Every picture is paired with its audio, and every block is delivered or counted as dropped | `tests/sync.rs::every_picture_comes_out_with_its_audio_and_nothing_vanishes` |
| Audio that arrives before the first picture joins it instead of being lost | `tests/sync.rs::audio_before_the_first_picture_joins_it_instead_of_being_lost` |
| A stalled consumer drops the oldest picture and block, and counts them | `tests/sync.rs::a_stalled_consumer_drops_the_oldest_and_counts_it` |
| Pictures still come out when no audio is sent at all | `tests/sync.rs::pictures_come_out_even_with_no_audio_at_all` |
| Compressed pictures and metadata pass through the synchroniser unpaired | `tests/sync.rs::compressed_pictures_and_metadata_pass_through_unpaired` |
| The block-scaled audio format is followed, silent channels included | `session::audio::tests::*` |
| The lossless float audio payload round trips bit for bit, `-0.0` and NaN included, and a silent channel costs no sample bytes | `wire::audio::tests::the_lossless_payload_round_trips_bit_for_bit`, `wire::audio::tests::the_bitmap_has_one_word_per_thirty_two_channels` |
| A lossless payload whose length disagrees with its bitmap is refused, and the receiver counts it as dropped | `wire::audio::tests::a_lossless_payload_that_disagrees_with_its_bitmap_is_refused`, `session::receiver::tests::a_lossless_block_that_disagrees_with_its_bitmap_is_counted_as_dropped` |
| A caller that asks for the lossless payload gets it back bit for bit through a session | `session::tests::loopback_carries_a_lossless_audio_block_bit_for_bit` |
| The audio codec tags select the documented payload formats, the compressed tag included | `session::audio::tests::codec_tags_are_the_documented_ones` |
| A metadata document reaches the caller | `session::tests::loopback_carries_a_metadata_document` |
| A colour description a caller states is written into the picture metadata, arrives intact, and the receiver converts with its matrix and range | `session::tests::a_colour_description_arrives_intact_and_guides_the_conversion` |
| A picture whose description says Rec. 601 is converted with Rec. 601 coefficients, and the same picture with Rec. 709 differs in the direction the coefficients predict | `session::tests::a_rec_601_picture_is_converted_with_rec_601_coefficients`, `color::tests::rec_601_is_converted_with_rec_601_coefficients`, `container::tests::decodes_a_picture_with_the_matrix_its_metadata_names` |
| A picture with no description sends no colour element and gets the documented Rec. 709, limited-range defaults | `session::tests::a_picture_without_a_description_uses_the_documented_defaults`, `color::tests::the_documented_defaults_are_rec_709_limited` |
| An unknown or malformed colour description falls back to the documented defaults without failing the picture | `wire::color::tests::an_unknown_value_falls_back_to_its_documented_default`, `wire::color::tests::a_malformed_element_is_read_as_no_description`, `wire::color::tests::malformed_attributes_are_read_as_their_documented_defaults`, `session::receiver::tests::an_unknown_colour_description_falls_back_without_failing_the_picture`, `session::receiver::tests::a_malformed_colour_description_is_read_as_absent` |
| A source depth a caller states is written into the picture metadata beside the colour description, arrives intact, and is reported on both delivery paths | `session::tests::a_source_depth_arrives_intact_and_is_readable_on_the_other_side`, `container::tests::decodes_a_picture_that_states_its_source_depth`, `tests/facade.rs::the_facade_reports_the_depth_and_colour_the_source_stated` |
| A picture that states no depth sends the metadata it always sent and reports the documented 8-bit default without a claim | `session::tests::a_picture_without_a_depth_reports_the_documented_eight_bit_default`, `session::tests::a_picture_without_a_description_uses_the_documented_defaults`, `wire::color::tests::a_picture_that_states_no_depth_is_byte_identical_to_the_old_document`, `session::receiver::tests::a_stated_depth_reaches_the_delivered_picture_and_an_absent_one_is_the_default` |
| An unknown depth falls back to the documented 8-bit default without failing the picture | `wire::color::tests::an_unknown_depth_falls_back_to_the_documented_default`, `wire::color::tests::an_absent_depth_is_the_documented_default_not_a_claim`, `session::receiver::tests::an_unknown_depth_falls_back_without_failing_the_picture`, `depth::tests::an_unknown_depth_is_not_accepted` |
| The depth uses the documented attribute of the colour companion element, and a depth alone still writes the colour defaults | `wire::color::tests::the_depth_rides_in_the_companion_element_and_comes_back`, `wire::color::tests::a_depth_only_document_writes_the_colour_defaults_too`, `names::tests::the_vocabulary_is_the_documented_one` |
| The colour metadata uses the documented element and attribute names, and the reader accepts both the wrapped and the direct form | `wire::color::tests::the_metadata_has_the_documented_elements_and_attributes`, `wire::color::tests::reads_a_direct_element_without_the_group` |
| A picture in any accepted input layout reaches the codec as the same picture as an equivalent RGBA frame | `session::tests::rgbx_reaches_the_codec_as_the_rgba_picture`, `session::tests::bgrx_reaches_the_codec_as_the_rgba_picture`, `session::tests::uyvy_reaches_the_codec_as_the_rgba_picture`, `session::tests::uyva_reaches_the_codec_as_the_rgba_picture`, `session::tests::p216_reaches_the_codec_as_the_rgba_picture`, `session::tests::pa16_reaches_the_codec_as_the_rgba_picture` (each sends the pattern as RGBA and in the layout over one loopback session; RGBX/BGRX are byte-identical, the four Y′CbCr layouts agree within a tolerance of 8, against a measured worst of 2) |
| The memory order, the padding byte and the chroma pairing of each new layout are pinned by exact bytes, not by a round trip | `color::layout_tests::rgbx_copies_the_channels_and_ignores_the_padding_byte`, `color::layout_tests::bgrx_swaps_red_and_blue_and_ignores_the_padding_byte`, `color::layout_tests::uyvy_pins_the_macro_pixel_order_and_the_chroma_pairing`, `color::layout_tests::uyva_copies_the_alpha_plane_through`, `color::layout_tests::p216_reads_the_high_byte_of_each_sixteen_bit_sample`, `color::layout_tests::pa16_copies_the_sixteen_bit_alpha_plane_through` |
| A packed 4:2:2 conversion produces exactly what the planar decoder produces from the same codes | `color::layout_tests::the_packed_conversion_matches_the_planar_decoder` |
| The 16-bit layouts are counted as two bytes per sample and four bytes per pixel (six with alpha) before a sample is read, and a packed or 16-bit 4:2:2 frame one pixel wide is refused with the reason | `frame::tests::the_16_bit_planes_are_counted_before_a_sample_is_read`, `frame::tests::a_one_pixel_wide_422_picture_is_refused_with_a_reason`, `session::tests::a_one_pixel_wide_422_frame_is_refused_by_the_sender`, `color::layout_tests::sizes_and_widths_are_checked_before_any_indexing`, `color::layout_tests::the_smallest_422_picture_converts` |
| A padded frame is read row by row, and a padded multi-plane frame keeps each plane at `stride × height` | `frame::tests::to_rgba_tightens_padded_rows_and_reorders_the_other_444_layouts`, `frame::tests::padded_planes_keep_their_own_offsets`, `color::layout_tests::padded_rows_are_accepted` |
| The reduced stream also follows a non-RGBA input layout, at the same payload as the RGBA picture when the conversion is exact | `session::encoder::tests::a_reduced_picture_from_a_packed_layout_is_the_reduced_rgba_picture` |
| The 10-bit 4:2:2 layout the core already converted is reachable through the sender | `frame::tests::to_rgba_converts_the_ten_bit_layout_that_has_always_been_accepted` |
| The name and the advertised capabilities arrive | `session::tests::loopback_learns_the_peer_name_and_capabilities` |
| A source with input enabled advertises only the capability: the document stream a peer sees is exactly the version, identify and capability elements, with no source-to-receiver endpoint element; a source with input off sends its old documents byte for byte | `session::tests::a_source_with_input_advertises_only_the_capability`, `session::tests::a_source_with_input_disabled_sends_its_documents_unchanged` |
| A peer's remote-input element is parsed and its address is exposed as `PeerInfo::remote_input`; an absent or empty address is `None`, never an empty string | `session::receiver::tests::a_source_remote_input_element_is_parsed_and_kept`, `session::receiver::tests::an_absent_remote_input_address_is_none_not_an_empty_string` |
| A peer's remote-input element is still recorded by the source, and a source that names no endpoint leaves a configured receiver with nothing to answer | `session::tests::a_peer_remote_input_endpoint_is_still_recorded`, `session::tests::a_source_names_no_endpoint_so_a_configured_receiver_sends_no_answer` |
| A receiver with no configured endpoint invents no answer, a configured one records that it answered a peer's element once, and an empty address is refused | `session::receiver::tests::a_peer_element_is_kept_and_no_answer_is_made_up`, `session::receiver::tests::a_configured_endpoint_answers_a_peers_element_once`, `session::tests::an_empty_receiver_remote_input_address_is_refused` |
| An unconfigured source and receiver exchange no remote-input document at all | `session::tests::loopback_learns_the_peer_name_and_capabilities` |
| The facade turns remote input on and the source advertises the capability without naming an endpoint | `tests/facade.rs::the_facade_advertises_remote_input_without_naming_an_endpoint` |
| A routing source refuses remote input instead of silently ignoring it | `tests/facade.rs::a_routing_source_cannot_accept_remote_input` |
| The remote-input elements carry the documented element and attribute names, and the receiver's answer is the same element with the other attribute | `session::xml::tests::the_remote_input_elements_have_the_documented_bytes`, `names::tests::the_vocabulary_is_the_documented_one` |
| A pointer event is the documented ten bytes and a key event the documented nine, and the captured samples decode to the coordinates, buttons, key and held state `kvm.md` §5, §6 and §12 record, with the timestamp at `[2..4]`, x at `[4..6]`, zero at `[6..8]` and y at `[8..10]`; the layout is pinned with `0x1234` at `[4..6]` and `0xabcd` at `[8..10]` and zero at `[6..8]` through the raw variant (because `0xabcd` is above the scale), the constructor clamps above `0x7fff`, and the encoder writes every coordinate it is given | `wire::kvm::tests::the_captured_pointer_events_decode_to_the_documented_fields`, `wire::kvm::tests::the_captured_key_events_decode_to_the_documented_fields`, `wire::kvm::tests::the_captured_element_value_decodes`, `wire::kvm::tests::a_pointer_at_1234_and_abcd_writes_x_at_four_y_at_eight_and_zero_at_six`, `wire::kvm::tests::a_coordinate_above_the_scale_is_written_as_given`, `kvm::tests::the_pointer_constructor_clamps_to_the_saturating_scale` |
| Both event kinds round trip through their bytes, their base64 value and the complete element — a decoded pointer comes back with x and y at the wire's offsets and `[6..8]` zero — and the documented key value is pinned byte for byte | `wire::kvm::tests::both_kinds_round_trip`, `wire::kvm::tests::a_decoded_pointer_event_is_encoded_with_x_and_y_where_the_capture_puts_them`, `wire::kvm::tests::the_documented_value_and_element_are_pinned`, `tests/properties.rs::a_remote_input_event_round_trips` |
| A remote-input event with a wrong length, an unknown first byte, unobserved button bits, non-zero key padding or a bad held byte is refused without panicking, as are arbitrary bytes and documents | `wire::kvm::tests::malformed_events_are_refused_without_panicking`, `tests/properties.rs::remote_input_bytes_never_panic`, `tests/properties.rs::remote_input_documents_never_panic`, `tests/fuzz_corpus.rs::mutated_remote_input_events_never_panic` |
| A receiver's pointer move, button press, key press and key release reach the source's caller in order with the same fields, over the existing control connection | `session::tests::loopback_carries_remote_input_events_in_order` |
| Sending an event after the session ended reports the session as gone instead of succeeding silently | `session::tests::sending_an_event_after_close_reports_the_session_gone` |
| A malformed event is counted and dropped, and the next well-formed event still arrives | `session::tests::a_malformed_remote_input_event_is_counted_and_the_session_carries_on` |
| A source that does not advertise remote input accepts nothing: the event is counted as dropped and never reaches the caller | `session::tests::a_source_that_does_not_advertise_remote_input_accepts_no_event` |
| The facade exposes both halves, and an event sent through `Receiver::send_kvm` comes back through `Sender::recv_event` unchanged | `tests/facade.rs::the_facade_carries_remote_input_events` |
| A caller-encoded picture crosses unchanged | `session::tests::loopback_carries_a_compressed_picture` |
| A received compressed picture is relayed without decoding | `tests/forward.rs::a_compressed_picture_crosses_a_relay_unchanged` |
| A caller-encoded audio access unit crosses unchanged, tagged with its codec and carrying the geometry and timestamp the caller gave | `session::tests::loopback_carries_a_compressed_audio_unit` |
| The audio geometry bounds are enforced before a compressed unit is written | `session::tests::compressed_audio_outside_the_geometry_bounds_is_refused` |
| A received compressed audio unit is relayed without decoding | `tests/forward.rs::a_compressed_audio_unit_crosses_a_relay_unchanged` |
| Pictures are written into one buffer the caller reuses, and the bytes match the ordinary frame path for the same picture | `session::tests::several_pictures_are_delivered_into_one_reused_buffer`, `tests/facade.rs::the_facade_delivers_pictures_into_a_reused_buffer` |
| A receive buffer too small for the picture is refused before a byte is written, and the receiver carries on | `session::tests::a_receive_buffer_too_small_is_refused_and_the_receiver_carries_on` |
| A picture larger than the caller's buffer is reported with the size it needs, not truncated | `session::tests::a_picture_larger_than_the_buffer_is_reported_not_truncated` |
| A compressed audio unit can be queued and is confirmed | `tests/queued.rs::a_queued_audio_unit_is_confirmed_and_delivered` |
| Frames can be queued and are confirmed on the wire | `tests/queued.rs::queued_frames_are_confirmed_and_delivered` |
| Several receivers are served at once | `session::tests::two_receivers_receive_the_same_picture` |
| The per-address limit is enforced | `session::tests::the_seventeenth_receiver_from_one_address_is_closed` |
| One receiver leaving does not stop the others | `session::tests::a_source_keeps_serving_after_one_receiver_leaves` |
| A picture of any generated geometry reaches every connected receiver, and every receiver gets the same decoded bytes from one encode | `session::tests::properties::a_generated_picture_reaches_every_receiver` |
| A source keeps serving every receiver through any generated pattern of departures and joins | `session::tests::properties::a_source_keeps_serving_through_client_churn` |
| Concurrent send calls reach both receivers in the same order, and the source counts each picture once | `session::tests::properties::concurrent_senders_serialise_frames_for_every_receiver` |
| A receiver rejoins a source that restarts at the same address, for generated restart counts and frames per cycle | `session::tests::properties::a_receiver_rejoins_after_generated_source_restarts` |
| The source and every receiver agree on the OR of generated tally changes, joins and departures | `session::tests::properties::tally_agrees_through_generated_changes` |
| The source encodes the lowest quality any receiver asked for through generated quality changes and churn, and every receiver gets a picture of that size | `session::tests::properties::quality_choice_agrees_through_generated_changes` |
| Garbage bytes, truncated frames, oversized headers and malformed or unknown documents on other connections do not stop a live receiver or one that joins afterwards | `session::tests::properties::unexpected_connections_do_not_disturb_a_media_session` |
| With the caller behind, every picture and audio block received is delivered or counted as dropped, never both and never neither; evicting state or metadata is not counted as a media drop | `session::tests::properties::receiver_counters_account_for_a_burst` |
| Idle peers are admitted up to the per-address limit; below it a real receiver still works, at it a real receiver is refused, and after the idle peers leave a new receiver is served | `session::tests::properties::the_source_recovers_after_many_idle_connections` |
| Tally is combined and echoed to every receiver | `session::tests::tally_is_the_or_across_receivers_and_echoed_to_all` |
| Program and preview are combined independently, and the source reports the combination through `Sender::tally_state` | `session::tests::program_and_preview_are_combined_independently_and_reported` |
| The facade sets program and preview independently, reports the combined tally at the source, and updates the `PeerInfo` tally echo | `tests/facade.rs::the_facade_exposes_program_and_preview_tally_independently` |
| The async wrappers expose the same independent program and preview tally | `tests/async_facade.rs::the_async_facade_sets_and_reads_program_and_preview_tally` |
| A receiver rejoins a source that comes back | `session::tests::a_receiver_reconnects_when_the_source_returns` |
| A receiver switches to the reduced stream mid-session and back | `session::tests::a_receiver_asks_for_the_reduced_stream_and_gets_it` |
| The reduced stream is half the caller's size, carries header `stream` zero, and is encoded at a lower quality | `session::tests::a_receiver_asks_for_the_reduced_stream_and_gets_it`, `session::encoder::tests::a_reduced_picture_is_half_the_size_at_a_lower_quality` |
| The lowest quality any session asked for wins, and the full stream returns when that session leaves | `session::tests::two_receivers_share_the_lowest_requested_stream` |
| A keyframe request is accepted and changes nothing | `session::tests::a_keyframe_request_is_accepted_and_changes_nothing` |
| The facade exposes the quality request and the reduced size reaches the caller | `tests/facade.rs::a_receiver_can_ask_for_the_reduced_stream_over_the_facade` |
| The quality a receiver asked for survives a reconnect | `session::tests::the_requested_quality_survives_a_reconnect` |
| A clean end is reported as such | `session::tests::a_closed_source_is_reported_as_a_clean_end` |
| A receiver follows a router to the real source and receives its picture | `session::tests::a_receiver_follows_a_router_to_the_real_source` |
| A chain of two routers ends at the real source, with both hops counted | `session::tests::a_chain_of_two_routers_ends_at_the_real_source` |
| Two routers that point at each other stop at the hop limit and report the failure instead of looping | `session::tests::two_routers_that_point_at_each_other_stop_at_the_hop_limit` |
| A receiver told not to follow routing stays on the router and reports the message and hop it was offered | `session::tests::a_receiver_that_does_not_follow_routing_keeps_the_router` |
| A routing source advertises the bare `routing` key, and a browser exposes the fact as more than a raw attribute | `discovery::tests::a_routing_source_advertises_the_bare_routing_key`, `discovery::tests::the_browser_keeps_the_groups_and_attributes_of_a_txt_record` |
| A source configured as a router through the facade points a receiver at a real source | `tests/facade.rs::a_facade_router_points_at_a_real_source` |
| A routing message has the documented element and attribute names | `session::xml::tests::a_routing_redirect_has_the_documented_bytes` |
| A published source advertises the groups it was given | `discovery::tests::a_source_advertises_the_groups_it_publishes_into` |
| An audio-only stream delivers every block, none dropped | `tests/sync.rs::an_audio_only_stream_delivers_every_block_and_drops_none` |
| Audio before the first picture goes out alone, later blocks pair | `tests/sync.rs::audio_before_the_first_picture_goes_out_alone_and_the_later_blocks_pair` |
| Audio waits its latency when no picture has come | `tests/sync.rs::audio_waits_its_latency_when_no_picture_has_come` |
| A source that carries audio and no video works | `session::tests::a_source_may_carry_audio_only` |
| A stamp the caller supplies is the stamp the peer sees | `session::tests::a_caller_supplied_stamp_is_what_the_peer_sees` |
| A subscriber is told when a source appears and leaves | `tests/monitor.rs::a_subscriber_is_told_when_a_source_appears_and_leaves` |
| A device advertisement is listed by a monitor, which subscribes and receives a property change | `discovery::tests::a_source_advertises_and_a_monitor_lists_and_watches_it` |
| Two monitors subscribed to one device both receive the same property change | `discovery::tests::two_monitors_both_receive_a_property_change` |
| Dropping an advertisement tells its subscribed monitors it went away | `discovery::tests::dropping_an_advertisement_tells_its_monitors` |
| Dropping a monitor tells every advertiser that its listener is gone | `discovery::tests::dropping_a_monitor_tells_its_advertisers` |
| A source counter is sent only after a monitor asks for it by name, and then at most once every five seconds, with the period driven by a manual clock rather than five seconds of sleep | `discovery::tests::a_counter_is_sent_only_when_asked_and_at_most_once_every_five_seconds` |
| A `<control_receiver>` reaches the advertised receiver byte for byte | `discovery::tests::a_control_receiver_reaches_the_advertiser_unchanged` |
| A malformed advertisement after a valid monitoring hello closes only that connection | `discovery::tests::a_malformed_advertisement_closes_only_its_connection` |
| The §3.12 obfuscation is the documented XOR-then-base64, with the key index wrapping at 125 and a known vector pinning both halves | `wire::obfuscate::tests::the_documented_short_vector_is_pinned`, `wire::obfuscate::tests::the_key_wraps_at_one_hundred_and_twenty_five`, `wire::obfuscate::tests::a_document_survives_a_round_trip`, `wire::obfuscate::tests::every_base64_padding_case_round_trips` |
| An obfuscated advertisement hello is accepted in the obfuscated form with `<compatible/>` | `discovery::tests::an_obfuscated_advertisement_is_accepted_in_the_obfuscated_form` |
| An obfuscated monitor hello is answered with a 63-character listener identifier, and a short one from a hostile server is refused | `discovery::tests::an_obfuscated_monitor_hello_gets_a_documented_listener_identifier`, `discovery::tests::a_hostile_servers_short_listener_identifier_is_refused` |
| The plain finder role still works unchanged on the same server as the obfuscated device roles | `discovery::tests::a_plain_finder_works_beside_the_obfuscated_roles` |
| A browse for one group lists only the sources in it, and no request lists all of them | `tests/facade.rs::browsing_one_group_lists_only_its_sources_through_a_server` |
| Group names are compared trimmed and ASCII case folded, an absent group key means `public`, and an empty value means no group | `source::tests::group_membership_ignores_surrounding_whitespace_and_ascii_case`, `discovery::tests::txt_group_defaults_are_public_and_none` |
| A source that advertises no group matches no requested group | `source::tests::a_source_that_advertises_no_group_matches_nothing` |
| A discovered source carries the groups and the raw attributes its record advertised | `discovery::tests::the_browser_keeps_the_groups_and_attributes_of_a_txt_record`, `source::tests::advertised_attributes_are_kept_as_they_arrived` |
| The vector colour path is the scalar path | `color::planar_tests::the_vector_path_matches_the_scalar_path` |
| A synthetic picture this repository assembles still decodes to the picture it was encoded from | `tests/captures.rs::every_capture_decodes_to_its_reference_picture` over `fixtures/captures/gradient/` and `fixtures/captures/flat-colour/`, written by `cargo run -p xtask -- fixture <name>` |
| A captured picture still decodes to the picture it was captured for | `tests/captures.rs::every_capture_decodes_to_its_reference_picture`, one fixture per directory under `fixtures/captures/`; no captured fixture is committed yet, so this row waits for one, while the two synthetic fixtures above keep the harness running |
| Arbitrary bytes never panic a parser | `properties` in the transport and core crates, and `fuzz_corpus` |
| Audio converts between float and 16-bit without wrapping | `frame::tests::audio_*` |
| The same async API runs on any executor | `tests/runtimes.rs`, one scenario under three runtimes |

Run them all with `cargo test --workspace --all-features`. The async scenario needs one
of the runtime features; CI runs the whole matrix.

The nine `session::tests::properties` cases drive real loopback sessions over the
inline carrier, the only media carrier implemented today. Multi-TCP, UDP
unicast/multicast and QUIC are specified in `protocol/transport.md` but not built;
none of these properties is claimed for them yet.

### The bridge example

`cargo run -p avconduit --example bridge` walks the path an external capture
application takes when it replaces its own SDK bindings with this library: it
discovers sources, opens one, prints the peer's name and capabilities, receives
video and audio, switches the open session to the reduced stream and back, sets
tally, and publishes a synthetic picture and audio block that a receiver of its own
confirms. It is a runnable check, not a test: it asserts nothing, it is not part of
CI, and it fails only when a call it makes returns an error. The external consumer
this example exists for (eiviz) pins this path for its migration.

On the machine the example was added on, one run against the reference
screen-capture source reported 1920×1080 before the request, 640×360 after asking
for the reduced stream, and 1920×1080 again after asking for the full one, with
`reconnects` zero throughout — the session was never reopened. A run against a
source that carries audio delivered 48 kHz stereo blocks beside the pictures.

## The codec in its own crate

The intra picture codec implementation is not in this repository any more. It lives in
the separate [`shq`](https://github.com/MikanseiLaboratory/shq-rs) crate, pinned to the
exact commit in `crates/avconduit-relay/Cargo.toml`, and its correctness is verified
there: 85 unit tests, the captured fixture, and the encode/decode round trip (that
repository's CI runs them). This workspace does not repeat those tests.

What this workspace still verifies is the integration, through `avconduit_relay::codec`:
the compatibility module and its `ConduitError` mapping, the wire layouts and field
positions the codec is handed, and the codec in a real session. The rows that carry
that are `tests/fuzz_corpus.rs::mutated_payloads_never_panic`,
`tests/properties.rs::decoding_arbitrary_payloads_never_panics`,
`tests/properties.rs::encoding_round_trips_within_tolerance`,
`tests/captures.rs::every_capture_decodes_to_its_reference_picture`, and the session
loopback tests above (`session::tests::loopback_sends_and_receives_one_mid_grey_picture`,
plus the rows that reach the codec through the sender).

## In CI

`.github/workflows/ci.yml` runs, on Windows and Linux: formatting, clippy with
`-D warnings`, a build with and without every feature, the tests with and without every
feature, the `no_std` core, the name guard, and rustdoc with `-D warnings`.

Coverage-guided fuzzing needs a sanitizer runtime that the Windows toolchain does not
provide, so it runs on Linux only. It found a bug in its own harness the first time it
ran, which is the reason it is worth having.

## Against a real peer

`interop/` is a separate workspace because it needs a proprietary runtime that cannot be
shipped or required by the library's own build. It drives the peer's bindings in both
directions — the peer finds our source by name and decodes our picture and audio, and we
decode theirs — and every test reports a loud skip when the runtime is absent, so a
machine without it cannot mistake a skip for a pass.

Beyond that, a three-way matrix was run by hand on one machine: each of three
implementations as sender against each as receiver, nine cells, all carrying a picture.
The cells that pair this library with the reference implementation were run through the
address-direct path, because that implementation's own browse could not see peers on
that host (its announcements were resolvable by the peer's finder, which is how the
cells were checked). Those nine cells are **not** part of CI: two of the three
implementations are not redistributable. What is repeatable in this repository is the
`interop/` pair above.

### Remote input

Remote input was verified against a real reference peer on one host, outside `interop/`,
in **both directions for pointer events**.

- **Their client to this library's source.** The client connected to this library's
  source, which advertised `ntk_kvm="true"`, and its pointer events arrived through
  `Sender::recv_event` as `Event::Kvm` carrying `Pointer { x, y, buttons }`, in arrival
  order. The evidence is those delivered events, not a packet capture. The source sent
  no `<ndi_kvm d="…"/>` element while this worked; that is why it now sends none.
- **This library's receiver to their source.** **Verified.** `Receiver::send_kvm` drove a
  real screen-capture source with input enabled, and the real pointer landed where the
  event named, on a 1920×1080 display: `(0, 0)` at `(0, 0)`, `(32767, 32767)` at the far
  corner `(1919, 1079)`, and `(65535, 65535)` at the same corner, saturating. A raw-field
  run that changed one pair at a time put `[4..6] = 0x7fff, [8..10] = 0x0000` at
  `(1919, 0)` and `[4..6] = 0x0000, [8..10] = 0x7fff` at `(0, 1079)`, so x is `[4..6]`
  and y is `[8..10]`. `kvm.md` §12 records both tables. The earlier readings that failed
  (`kvm.md` §8–§11) are withdrawn; §12 explains why and records the run that replaced
  them.

The coordinates are the little-endian `u16` at `[4..6]` and `[8..10]`, on a saturating
`0..=0x7fff` scale: the peer reached the far corner at `32767` and stayed there at
`65535`. `KvmEvent::MAX_POINTER_COORDINATE` is `0x7fff`, `KvmEvent::pointer` clamps above
it, and the decoder keeps whatever the wire carried. The earlier reading that put y at
`[6..8]` is wrong; that pair moves with x and is unmodelled.

What remains unmodelled is written down rather than implied: the pointer's `[6..8]`
field, written as zero; the timestamp at `[2..4]`, which a peer advances but which is not
required to change (the encoder writes zero); the wheel; and keys
outside ASCII. The third pointer button, touch, clipboard and release-on-disconnect are
likewise not implemented.

Not verified: a **key** event from a real peer, in either direction — no real peer's key
event has been observed, and no key event this library sends has been shown to type
anywhere. Only pointer events were produced and observed.

The early "KVM unavailable" failure in that work was a host firewall rule blocking the
port, not the protocol. None of this is repeatable in CI: the peer is not
redistributable, so the in-repository tests above still prove only this library against
itself.

## Not verified

- The trust handshake that shares the discovery server's port: the documents here say it
  is described elsewhere (discovery.md §7 item 10) and do not contain it, so nothing here
  implements it and nothing here pretends to.

- Anything about hardware capture: the harness
  (`tests/captures.rs::every_capture_decodes_to_its_reference_picture`, with the
  conventions in `fixtures/captures/README.md`) now runs on two checked-in
  synthetic fixtures, so its parsing, geometry and PSNR checks are exercised.
  Neither fixture comes from a real stream, so the "Capture-driven conformance"
  row of `scope.md` still has no peer to compare with. It waits for a captured
  container, the reference picture it must decode to, and a measured PSNR floor;
  one directory under `fixtures/captures/` is all it takes.
- The colour description and the source depth are verified only between this library's
  own sender and receiver. No peer has been observed reading our
  `ndi_color_info`/`x_idn_color` metadata or writing either element into a picture we
  decode, so the element and attribute names follow the documents but not a capture. The
  transfer function is carried and exposed and has no effect on the conversion, because
  no tone mapping is implemented; a picture whose samples really are HDR is therefore
  rendered as if its transfer function were SDR. The depth is likewise carried and
  exposed as a claim about the source and never changes the bytes: every picture is
  reconstructed at 8 bits per sample (§2.3), so a 10-bit source still arrives as 8-bit
  RGBA — a caller learns the depth, not the samples.
- The packed, RGBX/BGRX and 16-bit input layouts are verified against synthetic buffers
  built from the same Y′CbCr codes the codec's own RGB conversion derives, never against
  a capture API. In particular the 16-bit `P216`/`PA16` samples are read at their 8-bit
  code, the high byte of `v << 8` (§2.3): precision below the eight bits this library
  reconstructs at is not retained, and a buffer that is not MSB-aligned 8-bit content is
  outside what these tests cover. The 16-bit word is read little-endian, the byte order
  the existing 10-bit kernel and the wire use; `video.md` states the `v << 8` scaling but
  not the byte order, so that choice is unconfirmed against a capture. The alpha plane
  of `UYVA` is read with `width` bytes per row, the tight layout; a capture API that pads
  that plane to the colour stride is not exercised.
- The extended feature set's trust role is **authentication**, and it is not
  implemented. It is a different layer from the §3.12 obfuscation: the obfuscation is
  implemented (the known vector and the discovery tests above pin it), but it only
  XORs and base64-encodes the device documents. The key is in this repository's
  source, so the obfuscation hides the XML from a casual reader; it proves nothing
  about who sent a document, and a peer that wants to read or forge one can. The
  trust handshake the documents describe elsewhere remains out of scope.
- The monitoring wire is obfuscated but not authenticated, so the monitor path is
  verified only between this library's own server and clients, never against a
  reference peer.
- The relay sender does not yet publish its session counters through an
  advertisement; the property values a monitor sees are the ones an application sets
  on its `Advertisement`, not values derived from a running sender.
- Long-run behaviour: no soak test has been run for hours, so the memory and
  connection-leak claims rest on the code's shape rather than on measurement.
- The per-picture allocation claim of the caller-buffer path is a code-shape claim: no
  test counts allocations, so the tests named above show that one buffer is reused and
  that its contents match, not that the process allocated nothing. What the tests
  cannot see is stated in `scope.md`: the decoder's plane scratch is still allocated for
  every picture.
- Zero-copy send: the claim is code shape. No test counts allocations, and the codec
  still builds the bytes it encodes; what is gone is the transport copying a finished
  payload into a staging buffer before writing it.
- The routing hop limit is a local choice: `control.md` §3.7 has a receiver follow a
  router but fixes no bound, so `session::MAX_ROUTING_HOPS = 8` is this
  implementation's number. The tests prove a loop stops at that number, not that a
  peer implementation would choose the same one.
- A routing source keeps the session open after pointing. The documents say the
  receiver must stop its streams on that connection before opening the new session but
  do not say the router closes it; keeping it open lets the all-false element arrive
  and is what this implementation does. A source that closes immediately after the
  message is not exercised.
- The remote-input endpoint element is implemented from the vocabulary in the reference
  tools' string tables, not from a capture. A source here never sends one: the one real
  source observed sent none, so whether any peer sends `d` at all, which message kind
  would carry it, what an address in it looks like, and what the named endpoint says
  first are all still unknown. If a peer does send one, this implementation reads and
  records it as a kind-3 text document and passes the address through verbatim. The
  events themselves are implemented from captures (`protocol/kvm.md` §5, §6): kind-3 text
  documents on the existing control connection, with the separate `control + 2`
  connection §5 observed not dialled. The pointer layout — timestamp `[2..4]`, x `[4..6]`,
  unmodelled `[6..8]`, y `[8..10]`, saturating 0–32767 coordinates — is the one verified
  against a real peer in §12. Only ASCII keys and the two observed pointer buttons are
  modelled, and there is no wheel, touch or clipboard. The tests above prove input between
  this library's own source and receiver; the real-peer run recorded above proves both
  directions for pointer events, while a key event from a real peer, and any key this
  library sends typing anywhere, are still not observed.
- What a discovered source carries: the record's documented keys are the groups, the
  listing port, the routing marker and the extension tokens — there is no key for the
  stream kinds. A browse result therefore describes every source the same way, and a
  caller that needs to know what a source carries finds out by opening it. This is a
  property of the protocol, not a gap in this implementation.

## Keeping this honest

The rule this page exists to enforce: a claim is either named here with the test that
proves it, or marked as not verified. A green local run is not evidence on its own — CI
is what makes it one, and the last green run is the one worth quoting.

- Remote input is verified against a real peer in **both directions for pointer events**:
  the client's pointer events arrived through `Sender::recv_event`, and pointer events this
  library composed through `Receiver::send_kvm` moved a real pointer to the positions they
  named. `protocol/kvm.md` §7–§12 record the experiments that misled, why they failed, and
  the run that settled the layout and the scale.

- The pointer layout is verified from that run, not from a live capture's field reading: x
  is `[4..6]`, y is `[8..10]` on a saturating `0..=0x7fff` scale, and `[6..8]` and the
  `[2..4]` timestamp are unmodelled but optional. The earlier reading that put y at
  `[6..8]` is wrong, and §12 says so.

- Keys are **not verified** from a real peer in either direction: no real peer's key event
  has been observed, and no key event this library sends has been shown to type anywhere.
  A green local loopback proves the frames agree with each other, not that a peer types.

### Interoperability against the reference bindings and the reference tools

Run on this machine against the reference bindings at version 3 and the reference tools
installed here, with a harness that drives either side through that bindings' public API:

| case | result |
|---|---|
| reference bindings sender → this library's receiver | source found, **340 frames** at 1280×720 |
| this library's sender → reference bindings receiver | source found, **168 frames** at 1280×720 |
| this library's source → the reference monitor tool | played, window title `NDI - DESKTOP-BUIITN0 (avconduitInterop) (720/29.97p)` |
| the reference screen capture tool → this library's receiver | **216 frames** at 1920×1080 |

The bindings' own KVM API is behind their advanced edition, which needs the advanced SDK at
build time; only the standard SDK is installed here, so that path could not be built. Remote
input was therefore verified against the reference tools directly, as the rows above record.
