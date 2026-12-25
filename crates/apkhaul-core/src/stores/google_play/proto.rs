//! The messages of Google Play, with only the fields that are needed.
//!
//! The field numbers are those of `GooglePlay.proto` in `googleplay-protobuf` 3.0.0, and
//! `served_version_code` comes from the same file in a newer `gplayapi`.

use crate::protobuf::{Message, Writer};
use crate::{Error, Result};

/// Most values in a repeated field, because an empty message takes two bytes and becomes a struct of
/// more than a hundred. The longest list is that of the split APKs, a few for each feature module.
const MAX_REPEATED: usize = 1000;

/// A message that the store sends or gets.
pub(super) trait Record: Sized {
    fn read(message: Message<'_>) -> Result<Self>;

    fn write(&self, writer: &mut Writer);

    fn decode(data: &[u8]) -> Result<Self> {
        Self::read(Message::new(data))
    }

    fn encode(&self) -> Vec<u8> {
        let mut writer = Writer::default();
        self.write(&mut writer);
        writer.finish()
    }
}

macro_rules! field_type {
    (optional $($kind:tt)+) => { Option<field_type!($($kind)+)> };
    (repeated $($kind:tt)+) => { Vec<field_type!($($kind)+)> };
    (string) => { String };
    (int32) => { i32 };
    (int64) => { i64 };
    (fixed64) => { u64 };
    (bool) => { bool };
    (message($message:ident)) => { $message };
}

macro_rules! read_field {
    ($data:ident, $tag:literal, optional $($kind:tt)+) => {
        if $data.has($tag)? {
            Some(read_field!($data, $tag, $($kind)+))
        } else {
            None
        }
    };
    ($data:ident, $tag:literal, repeated string) => {
        collect($tag, $data.texts($tag).map(|text| text.map(str::to_owned)))?
    };
    ($data:ident, $tag:literal, repeated message($message:ident)) => {
        collect($tag, $data.messages($tag).map(|message| $message::read(message?)))?
    };
    ($data:ident, $tag:literal, string) => { $data.text($tag)?.to_owned() };
    ($data:ident, $tag:literal, int32) => { int32($tag, $data.number($tag)?)? };
    ($data:ident, $tag:literal, int64) => { $data.number($tag)?.cast_signed() };
    ($data:ident, $tag:literal, fixed64) => { $data.fixed64($tag)? };
    ($data:ident, $tag:literal, bool) => { $data.number($tag)? != 0 };
    ($data:ident, $tag:literal, message($message:ident)) => {
        $message::read($data.message($tag)?)?
    };
}

macro_rules! write_field {
    ($writer:ident, $tag:literal, $value:ident, string) => {
        $writer.bytes($tag, $value.as_bytes())
    };
    ($writer:ident, $tag:literal, $value:ident, int32) => {
        $writer.number($tag, i64::from(*$value).cast_unsigned())
    };
    ($writer:ident, $tag:literal, $value:ident, int64) => {
        $writer.number($tag, $value.cast_unsigned())
    };
    ($writer:ident, $tag:literal, $value:ident, fixed64) => {
        $writer.fixed64($tag, *$value)
    };
    ($writer:ident, $tag:literal, $value:ident, bool) => {
        $writer.number($tag, u64::from(*$value))
    };
    ($writer:ident, $tag:literal, $value:ident, message($message:ident)) => {
        $writer.bytes($tag, &$value.encode())
    };
}

/// Declares messages in almost the same way as a `.proto` file. They have tokens and download URLs
/// in them, so `Debug` doesn't show the content.
macro_rules! messages {
    ($($name:ident {
        $($label:ident $kind:ident $(($message:ident))? $field:ident = $tag:literal;)*
    })*) => {$(
        #[derive(Clone, Default, PartialEq)]
        pub(super) struct $name {
            $(pub(super) $field: field_type!($label $kind $(($message))?),)*
        }

        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.debug_struct(stringify!($name)).finish_non_exhaustive()
            }
        }

        impl Record for $name {
            fn read(data: Message<'_>) -> Result<Self> {
                Ok(Self {
                    $($field: read_field!(data, $tag, $label $kind $(($message))?),)*
                })
            }

            fn write(&self, writer: &mut Writer) {
                $(for value in self.$field.iter() {
                    write_field!(writer, $tag, value, $kind $(($message))?);
                })*
            }
        }
    )*};
}

messages! {
    AndroidCheckinRequest {
        optional int64 id = 2;
        optional message(AndroidCheckin) checkin = 4;
        optional string locale = 6;
        optional string time_zone = 12;
        optional int32 version = 14;
        optional message(DeviceConfiguration) device_configuration = 18;
        optional int32 fragment = 20;
    }

    AndroidCheckin {
        optional message(AndroidBuild) build = 1;
        optional int64 last_checkin_msec = 2;
        optional string cell_operator = 6;
        optional string sim_operator = 7;
        optional string roaming = 8;
        optional int32 user_number = 9;
    }

    AndroidBuild {
        optional string id = 1;
        optional string product = 2;
        optional string carrier = 3;
        optional string radio = 4;
        optional string bootloader = 5;
        optional string client = 6;
        optional int64 timestamp = 7;
        optional int32 google_services = 8;
        optional string device = 9;
        optional int32 sdk_version = 10;
        optional string model = 11;
        optional string manufacturer = 12;
        optional string build_product = 13;
        optional bool ota_installed = 14;
    }

    DeviceConfiguration {
        optional int32 touch_screen = 1;
        optional int32 keyboard = 2;
        optional int32 navigation = 3;
        optional int32 screen_layout = 4;
        optional bool has_hard_keyboard = 5;
        optional bool has_five_way_navigation = 6;
        optional int32 screen_density = 7;
        optional int32 gl_es_version = 8;
        repeated string system_shared_library = 9;
        repeated string system_available_feature = 10;
        repeated string native_platform = 11;
        optional int32 screen_width = 12;
        optional int32 screen_height = 13;
        repeated string system_supported_locale = 14;
        repeated string gl_extension = 15;
        repeated message(DeviceFeature) device_feature = 26;
    }

    DeviceFeature {
        optional string name = 1;
        optional int32 value = 2;
    }

    AndroidCheckinResponse {
        optional fixed64 android_id = 7;
        optional string device_checkin_consistency_token = 12;
    }

    UploadDeviceConfigRequest {
        optional message(DeviceConfiguration) device_configuration = 1;
    }

    ResponseWrapper {
        optional message(Payload) payload = 1;
        optional message(ServerCommands) commands = 2;
    }

    ServerCommands {
        optional string display_error_message = 2;
    }

    Payload {
        optional message(DetailsResponse) details_response = 2;
        optional message(BuyResponse) buy_response = 4;
        optional message(TocResponse) toc_response = 6;
        optional message(DeliveryResponse) delivery_response = 21;
        optional message(UploadDeviceConfigResponse) upload_device_config_response = 28;
    }

    UploadDeviceConfigResponse {
        optional string upload_device_config_token = 1;
    }

    TocResponse {
        optional string tos_content = 3;
        optional string tos_token = 7;
        optional string cookie = 22;
    }

    DetailsResponse {
        optional message(Item) item = 4;
    }

    Item {
        repeated message(Offer) offer = 8;
        optional message(Availability) availability = 9;
        optional message(DocumentDetails) details = 13;
    }

    Offer {
        optional int64 micros = 1;
        optional bool checkout_flow_required = 5;
        optional int32 offer_type = 8;
    }

    Availability {
        optional int32 restriction = 5;
    }

    DocumentDetails {
        optional message(AppDetails) app_details = 1;
    }

    AppDetails {
        optional int64 version_code = 3;
        optional string version_string = 4;
        optional string package_name = 14;
    }

    BuyResponse {
        optional string encoded_delivery_token = 55;
    }

    DeliveryResponse {
        optional int32 status = 1;
        optional message(AndroidAppDeliveryData) app_delivery_data = 2;
    }

    AndroidAppDeliveryData {
        optional int64 download_size = 1;
        optional string sha1 = 2;
        optional string download_url = 3;
        repeated message(AppFileMetadata) additional_file = 4;
        repeated message(SplitDeliveryData) split_delivery_data = 15;
        optional string sha256 = 19;
        optional message(DexMetadata) dex_metadata = 21;
        optional int32 served_version_code = 29;
    }

    AppFileMetadata {
        optional int32 file_type = 1;
        optional int32 version_code = 2;
        optional int64 size = 3;
        optional string download_url = 4;
        optional string sha1 = 8;
    }

    SplitDeliveryData {
        optional string name = 1;
        optional int64 download_size = 2;
        optional string sha1 = 4;
        optional string download_url = 5;
        optional string sha256 = 9;
    }

    DexMetadata {
        optional int64 download_size = 1;
        optional string sha256 = 2;
        optional string download_url = 3;
    }
}

fn collect<T>(number: u64, values: impl Iterator<Item = Result<T>>) -> Result<Vec<T>> {
    let mut all = Vec::new();
    for value in values {
        if all.len() == MAX_REPEATED {
            return Err(Error::Parse(format!(
                "field {number} occurs more than {MAX_REPEATED} times"
            )));
        }
        all.push(value?);
    }
    Ok(all)
}

/// A negative number is encoded with 64 bits.
fn int32(number: u64, value: u64) -> Result<i32> {
    value
        .cast_signed()
        .try_into()
        .map_err(|_| Error::Parse(format!("field {number} has more than 32 bits")))
}
