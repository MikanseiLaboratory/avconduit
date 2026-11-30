# Remote input (keyboard, pointer)

Status: **vocabulary confirmed, event framing not yet captured.** This chapter records
what has been observed and what is still unknown. Everything below marked "confirmed"
was read out of the reference tools' own string tables; nothing here has been observed
on a wire yet, and the framing of the input events themselves is not known.

## 1. What is known

### 1.1 The capability

**Confirmed.** A source that accepts remote input advertises it in the connection
metadata it sends after the receiver's opening sequence:

```
<ndi_capabilities ntk_ptz="false" ntk_record="false" web_control="" ntk_kvm="%s" ndi_type="NDI"/>
```

`%s` is a text flag — `true` or `false` — and the element is the same one that carries
the other capability attributes. A receiver reads it to decide whether to offer the
controls at all.

### 1.2 The handshake

**Confirmed as vocabulary, not as sequence.** Two elements exist, one per direction:

| Direction | Element |
|---|---|
| source → receiver | `<ndi_kvm d="%s"/>` |
| receiver → source | `<ndi_kvm u="%s"/>` |

Both carry one address in a quoted attribute. The names suggest one is the endpoint a
receiver connects to in order to send input and the other the endpoint the receiver
offers back, but which is which, and what the address looks like ( `ip:port`, a URL, a
bare port) has not been seen.

**Confirmed.** They travel as ordinary text containers on the control connection, the
same way `ndi_identify` and the tally echo do: the element names appear beside the
capability element names in the tool's string table, and the control channel is the only
place those elements are built.

### 1.3 The events

**Confirmed from the reference binding's public API** — this is the model the wire has
to express, not the wire itself:

- keys, by code, with press and release;
- three pointer buttons (left, middle, right), press and release;
- a pointer position in normalised coordinates;
- a wheel with a vertical and a horizontal axis;
- touch points, each a pair of coordinates, with a count;
- clipboard text;
- the notion of *held* input: a session that ends must release every key and button it
  pressed, or the remote machine keeps them down.

**Not known:** how any of that is encoded, whether events are text or binary, whether
the connection is the control connection itself or the endpoint the handshake names, and
what the first message on that endpoint is.

## 2. Open questions

1. Which of `d` and `u` names the endpoint the receiver connects to, and what its value
   looks like.
2. The first exchange on that endpoint: greeting, version, refusal.
3. The encoding of every event in §1.3, including coordinate ranges and the key code
   space.
4. Whether the endpoint is obfuscated the way the device protocol of the discovery
   service is (`discovery.md` §3.12).
5. Whether the clipboard is a separate stream and how it is bounded.

## 3. How to settle them

The capture host must see the traffic between a source with remote input enabled and a
receiver driving it. Two arrangements, both of which keep this repository's own code on
one end and therefore need no packet-level privileges:

1. **Our receiver, their source.** Enable the source's remote-input control, connect with
   `avconduit`, and read `<ndi_kvm d="…"/>` out of the control channel; then connect to
   that endpoint and record what the server says first.
2. **Their receiver, our source.** Advertise `ntk_kvm="true"` and send
   `<ndi_kvm d="…"/>` pointing at a listener of ours; the reference receiver will connect
   to it, and everything it sends is then visible byte for byte.

Arrangement 2 is the one to reach for first: it observes the client's messages, which is
the half this library needs to emit.
