//! The device a monitoring connection talks about (`discovery.md` §3.13).
//!
//! A monitoring connection is about one subject: a source or a receiver. A
//! [`Device`] describes the advertisement a device sends, and a [`DeviceInfo`] is
//! the small part of an advertisement a monitor needs to list it and subscribe to
//! it. Both are plain values: the handles that keep a connection open live in
//! [`client`](super::client), and the server that relays between them lives in
//! [`server`](super::server).

use crate::wire::names;

/// The subject of a monitoring connection: a source or a receiver.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum DeviceKind {
    /// A source that advertises itself and its status.
    Source,

    /// A receiver that advertises itself and its status.
    Receiver,
}

impl DeviceKind {
    /// The element that names one advertisement of this kind (§3.13).
    pub(crate) fn element(self) -> &'static str {
        match self {
            Self::Source => names::SOURCE,
            Self::Receiver => names::RECEIVER,
        }
    }

    /// The root of the list of advertisements of this kind (§3.14).
    pub(crate) fn list_element(self) -> &'static str {
        match self {
            Self::Source => names::SOURCES,
            Self::Receiver => names::RECEIVERS,
        }
    }

    /// The child element holding an advertisement's identifier (§3.13).
    pub(crate) fn id_element(self) -> &'static str {
        match self {
            Self::Source => names::SOURCE_ID,
            Self::Receiver => names::RECEIVER_ID,
        }
    }

    /// The element a monitor sends to list advertisements of this kind (§3.14).
    pub(crate) fn query_element(self) -> &'static str {
        match self {
            Self::Source => names::QUERY_SOURCES,
            Self::Receiver => names::QUERY_RECEIVERS,
        }
    }

    /// The wrapper telling monitors that advertisements of this kind went away
    /// (§3.14).
    pub(crate) fn remove_element(self) -> &'static str {
        match self {
            Self::Source => names::REMOVE_SOURCES,
            Self::Receiver => names::REMOVE_RECEIVERS,
        }
    }

    /// The `events_type` value of an event about this kind (§3.14).
    pub(crate) fn events_type(self) -> &'static str {
        match self {
            Self::Source => names::SOURCE,
            Self::Receiver => names::RECEIVER,
        }
    }

    /// The kind an element name advertises, if it is one.
    pub(crate) fn from_element(element: &str) -> Option<Self> {
        if element == names::SOURCE {
            Some(Self::Source)
        } else if element == names::RECEIVER {
            Some(Self::Receiver)
        } else {
            None
        }
    }
}

/// One property a device advertises and can report (`discovery.md` §3.13).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Property {
    /// The property's name, as a monitor asks for it.
    pub(crate) name: String,

    /// The type name the advertisement declares.
    pub(crate) type_name: String,

    /// Whether a monitor is subscribed without asking.
    pub(crate) autosub: bool,
}

/// The advertisement a device sends to a discovery server (`discovery.md` §3.13).
///
/// The identifiers are version-4 UUIDs unless the caller supplies one with
/// [`Device::with_id`], and the declared properties start out as the documented
/// list for the device's kind: a caller may add to it with
/// [`Device::with_property`], but it does not have to name the standard fields.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Device {
    /// The subject this advertisement is about.
    pub(crate) kind: DeviceKind,

    /// The advertisement's identifier.
    pub(crate) id: String,

    /// The device's human-readable name.
    pub(crate) name: String,

    /// The control port of a source; `0` for a receiver.
    pub(crate) port: u16,

    /// The groups a source belongs to; empty for a receiver.
    pub(crate) groups: Vec<String>,

    /// The device type of a receiver, `video` by the documented shape.
    pub(crate) device_type: String,

    /// The input identifier of a receiver.
    pub(crate) input_id: String,

    /// The input name of a receiver.
    pub(crate) input_name: String,

    /// The monitorable properties the advertisement declares.
    pub(crate) properties: Vec<Property>,
}

impl Device {
    /// A source advertisement carrying the documented source property list.
    pub fn source(name: &str, port: u16) -> Self {
        Self {
            kind: DeviceKind::Source,
            id: super::entropy::uuid_v4(),
            name: name.to_owned(),
            port,
            groups: vec![names::GROUP_PUBLIC.to_owned()],
            device_type: names::RECEIVER_TYPE_VIDEO.to_owned(),
            input_id: String::new(),
            input_name: String::new(),
            properties: declared(names::SOURCE_PROPERTIES),
        }
    }

    /// A receiver advertisement carrying the documented receiver property list.
    pub fn receiver(name: &str) -> Self {
        Self {
            kind: DeviceKind::Receiver,
            id: super::entropy::uuid_v4(),
            name: name.to_owned(),
            port: 0,
            groups: Vec::new(),
            device_type: names::RECEIVER_TYPE_VIDEO.to_owned(),
            input_id: super::entropy::uuid_v4(),
            input_name: names::INPUT_NAME_DEFAULT.to_owned(),
            properties: declared(names::RECEIVER_PROPERTIES),
        }
    }

    /// The advertisement's identifier.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Whether this is a source or a receiver advertisement.
    pub fn kind(&self) -> DeviceKind {
        self.kind
    }

    /// The device's human-readable name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Uses `id` instead of the generated one, for a device that keeps its
    /// identity across restarts (§6 of the discovery document).
    #[must_use]
    pub fn with_id(mut self, id: &str) -> Self {
        self.id = id.to_owned();

        self
    }

    /// Sets the groups a source advertisement belongs to.
    #[must_use]
    pub fn with_groups(mut self, groups: &[&str]) -> Self {
        self.groups = groups.iter().map(|group| (*group).to_owned()).collect();

        self
    }

    /// Sets the device type and input a receiver advertisement declares.
    #[must_use]
    pub fn with_input(mut self, device_type: &str, input_id: &str, input_name: &str) -> Self {
        self.device_type = device_type.to_owned();
        self.input_id = input_id.to_owned();
        self.input_name = input_name.to_owned();

        self
    }

    /// Declares one more property, replacing a declaration of the same name.
    #[must_use]
    pub fn with_property(mut self, name: &str, type_name: &str) -> Self {
        self.declare(Property {
            name: name.to_owned(),
            type_name: type_name.to_owned(),
            autosub: false,
        });

        self
    }

    /// Declares one more property that a monitor is subscribed to without asking.
    #[must_use]
    pub fn with_autosub_property(mut self, name: &str, type_name: &str) -> Self {
        self.declare(Property {
            name: name.to_owned(),
            type_name: type_name.to_owned(),
            autosub: true,
        });

        self
    }

    /// Adds or replaces one declaration.
    fn declare(&mut self, property: Property) {
        match self
            .properties
            .iter_mut()
            .find(|existing| existing.name == property.name)
        {
            Some(existing) => *existing = property,
            None => self.properties.push(property),
        }
    }
}

/// Builds the default declarations from a documented name/type list.
fn declared(list: &[(&str, &str)]) -> Vec<Property> {
    list.iter()
        .map(|(name, type_name)| Property {
            name: (*name).to_owned(),
            type_name: (*type_name).to_owned(),
            autosub: false,
        })
        .collect()
}

/// The small part of an advertisement a monitor lists (`discovery.md` §3.14).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceInfo {
    /// The advertisement's identifier.
    id: String,

    /// Whether it is a source or a receiver.
    kind: DeviceKind,

    /// The device's human-readable name.
    name: String,
}

impl DeviceInfo {
    /// Builds one listed device.
    pub(crate) fn new(id: String, kind: DeviceKind, name: String) -> Self {
        Self { id, kind, name }
    }

    /// The advertisement's identifier, which a subscription names.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Whether this is a source or a receiver.
    pub fn kind(&self) -> DeviceKind {
        self.kind
    }

    /// The device's human-readable name.
    pub fn name(&self) -> &str {
        &self.name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_declares_the_documented_source_properties() {
        let device = Device::source("STUDIO (Main)", 5961);

        assert_eq!(device.kind(), DeviceKind::Source);
        assert_eq!(device.port, 5961);
        assert_eq!(device.properties.len(), names::SOURCE_PROPERTIES.len());

        for counter in names::COUNTER_PROPERTIES {
            assert!(
                device
                    .properties
                    .iter()
                    .any(|property| property.name == *counter),
                "the source list does not declare {counter}"
            );
        }
    }

    #[test]
    fn a_declaration_can_be_added_and_replaced() {
        let device = Device::receiver("VIEW")
            .with_property("vendor", names::PROPERTY_STRING)
            .with_property("vendor", names::PROPERTY_INT)
            .with_autosub_property("tally-on-program", names::PROPERTY_BOOL);

        assert_eq!(
            device
                .properties
                .iter()
                .filter(|property| property.name == "vendor")
                .count(),
            1
        );
        assert_eq!(
            device
                .properties
                .iter()
                .find(|property| property.name == "vendor")
                .map(|property| property.type_name.as_str()),
            Some(names::PROPERTY_INT)
        );
        assert!(
            device
                .properties
                .iter()
                .any(|property| property.name == "tally-on-program" && property.autosub)
        );
    }

    #[test]
    fn generated_identifiers_are_version_four_uuids() {
        let id = Device::receiver("VIEW").id().to_owned();
        let groups: Vec<&str> = id.split('-').collect();

        assert_eq!(groups.len(), 5);
        assert_eq!(
            groups.iter().map(|group| group.len()).collect::<Vec<_>>(),
            [8, 4, 4, 4, 12]
        );
        assert!(groups[2].starts_with('4'), "{id} is not version 4");
        assert!(
            matches!(
                groups[3].as_bytes().first(),
                Some(b'8' | b'9' | b'a' | b'b')
            ),
            "{id} has no RFC 4122 variant"
        );
        assert!(
            id.chars()
                .all(|character| character == '-' || character.is_ascii_hexdigit())
        );
    }
}
