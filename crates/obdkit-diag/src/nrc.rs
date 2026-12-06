//! Negative response codes.

use std::fmt;

macro_rules! negative_response_codes {
    ($( $value:literal $name:ident $text:literal, )*) => {
        /// The reason a control unit gives for refusing a request, named as in
        /// ISO 14229-1.
        ///
        /// A code is kept as [`NegativeResponseCode::Other`] when the standard the request
        /// belongs to gives it no meaning this crate is sure of: a code ISO 14229-1
        /// reserves or leaves to the manufacturer, and, for a KWP2000 request, every code
        /// the two standards do not define alike.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum NegativeResponseCode {
            $( #[doc = $text] $name, )*
            /// A code without a name here. The byte is what the control unit sent.
            Other(u8),
        }

        impl NegativeResponseCode {
            /// The code for a byte, read as ISO 14229-1 defines it.
            pub fn from_byte(byte: u8) -> Self {
                match byte {
                    $( $value => Self::$name, )*
                    other => Self::Other(other),
                }
            }

            /// The byte sent by the control unit.
            pub fn byte(self) -> u8 {
                match self {
                    $( Self::$name => $value, )*
                    Self::Other(byte) => byte,
                }
            }

            /// The meaning of the code in words.
            pub fn description(self) -> &'static str {
                match self {
                    $( Self::$name => $text, )*
                    Self::Other(_) => "code without a name",
                }
            }
        }

        #[cfg(test)]
        const DEFINED: &[u8] = &[ $( $value, )* ];
    };
}

negative_response_codes! {
    0x10 GeneralReject "general reject",
    0x11 ServiceNotSupported "service not supported",
    0x12 SubFunctionNotSupported "sub-function not supported",
    0x13 IncorrectMessageLengthOrInvalidFormat "incorrect message length or invalid format",
    0x14 ResponseTooLong "response too long",
    0x21 BusyRepeatRequest "busy, repeat request",
    0x22 ConditionsNotCorrect "conditions not correct",
    0x24 RequestSequenceError "request sequence error",
    0x25 NoResponseFromSubnetComponent "no response from subnet component",
    0x26 FailurePreventsExecutionOfRequestedAction "failure prevents execution of requested action",
    0x31 RequestOutOfRange "request out of range",
    0x33 SecurityAccessDenied "security access denied",
    0x34 AuthenticationRequired "authentication required",
    0x35 InvalidKey "invalid key",
    0x36 ExceededNumberOfAttempts "exceeded number of attempts",
    0x37 RequiredTimeDelayNotExpired "required time delay not expired",
    0x38 SecureDataTransmissionRequired "secure data transmission required",
    0x39 SecureDataTransmissionNotAllowed "secure data transmission not allowed",
    0x3A SecureDataVerificationFailed "secure data verification failed",
    0x50 CertificateInvalidTimePeriod "certificate verification failed: invalid time period",
    0x51 CertificateInvalidSignature "certificate verification failed: invalid signature",
    0x52 CertificateInvalidChainOfTrust "certificate verification failed: invalid chain of trust",
    0x53 CertificateInvalidType "certificate verification failed: invalid type",
    0x54 CertificateInvalidFormat "certificate verification failed: invalid format",
    0x55 CertificateInvalidContent "certificate verification failed: invalid content",
    0x56 CertificateInvalidScope "certificate verification failed: invalid scope",
    0x57 CertificateInvalidCertificate "certificate verification failed: invalid certificate (revoked)",
    0x58 OwnershipVerificationFailed "ownership verification failed",
    0x59 ChallengeCalculationFailed "challenge calculation failed",
    0x5A SettingAccessRightsFailed "setting access rights failed",
    0x5B SessionKeyCreationOrDerivationFailed "session key creation or derivation failed",
    0x5C ConfigurationDataUsageFailed "configuration data usage failed",
    0x5D DeAuthenticationFailed "de-authentication failed",
    0x70 UploadDownloadNotAccepted "upload or download not accepted",
    0x71 TransferDataSuspended "transfer data suspended",
    0x72 GeneralProgrammingFailure "general programming failure",
    0x73 WrongBlockSequenceCounter "wrong block sequence counter",
    0x78 ResponsePending "request correctly received, response pending",
    0x7E SubFunctionNotSupportedInActiveSession "sub-function not supported in active session",
    0x7F ServiceNotSupportedInActiveSession "service not supported in active session",
    0x81 RpmTooHigh "engine speed too high",
    0x82 RpmTooLow "engine speed too low",
    0x83 EngineIsRunning "engine is running",
    0x84 EngineIsNotRunning "engine is not running",
    0x85 EngineRunTimeTooLow "engine run time too low",
    0x86 TemperatureTooHigh "temperature too high",
    0x87 TemperatureTooLow "temperature too low",
    0x88 VehicleSpeedTooHigh "vehicle speed too high",
    0x89 VehicleSpeedTooLow "vehicle speed too low",
    0x8A ThrottleOrPedalTooHigh "throttle or pedal too high",
    0x8B ThrottleOrPedalTooLow "throttle or pedal too low",
    0x8C TransmissionRangeNotInNeutral "transmission range not in neutral",
    0x8D TransmissionRangeNotInGear "transmission range not in gear",
    0x8F BrakeSwitchNotClosed "brake switch not closed",
    0x90 ShifterLeverNotInPark "shifter lever not in park",
    0x91 TorqueConverterClutchLocked "torque converter clutch locked",
    0x92 VoltageTooHigh "voltage too high",
    0x93 VoltageTooLow "voltage too low",
    0x94 ResourceTemporarilyNotAvailable "resource temporarily not available",
}

/// The codes ISO 14230-3 (KWP2000) and ISO 14229-1 define alike.
const SHARED_WITH_KWP2000: [u8; 10] = [0x10, 0x11, 0x12, 0x21, 0x31, 0x33, 0x35, 0x36, 0x37, 0x78];

impl NegativeResponseCode {
    /// This code as a KWP2000 control unit means it: named if both standards define it
    /// alike, otherwise the byte alone.
    pub(crate) fn as_kwp2000(self) -> Self {
        if SHARED_WITH_KWP2000.contains(&self.byte()) {
            self
        } else {
            Self::Other(self.byte())
        }
    }
}

impl fmt::Display for NegativeResponseCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (0x{:02X})", self.description(), self.byte())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_byte_survives_a_round_trip() {
        for byte in 0u8..=0xFF {
            let code = NegativeResponseCode::from_byte(byte);
            assert_eq!(code.byte(), byte, "0x{byte:02X}");
            assert_eq!(
                matches!(code, NegativeResponseCode::Other(_)),
                !DEFINED.contains(&byte),
                "0x{byte:02X}"
            );
        }
    }

    #[test]
    fn the_table_holds_these_codes_and_no_others() {
        // Written out here, not derived from the table, so a change to the table fails this.
        let mut expected: Vec<u8> = vec![0x10, 0x11, 0x12, 0x13, 0x14, 0x21, 0x22, 0x24, 0x25];
        expected.extend([0x26, 0x31, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A]);
        expected.extend(0x50..=0x5D);
        expected.extend([0x70, 0x71, 0x72, 0x73, 0x78, 0x7E, 0x7F]);
        expected.extend(0x81..=0x8D);
        expected.extend(0x8F..=0x94);
        assert_eq!(DEFINED, expected);
    }

    #[test]
    fn every_code_is_pinned_to_its_byte() {
        use NegativeResponseCode as Code;
        // Byte and name side by side, as in the table of ISO 14229-1.
        let table: [(u8, Code); 59] = [
            (0x10, Code::GeneralReject),
            (0x11, Code::ServiceNotSupported),
            (0x12, Code::SubFunctionNotSupported),
            (0x13, Code::IncorrectMessageLengthOrInvalidFormat),
            (0x14, Code::ResponseTooLong),
            (0x21, Code::BusyRepeatRequest),
            (0x22, Code::ConditionsNotCorrect),
            (0x24, Code::RequestSequenceError),
            (0x25, Code::NoResponseFromSubnetComponent),
            (0x26, Code::FailurePreventsExecutionOfRequestedAction),
            (0x31, Code::RequestOutOfRange),
            (0x33, Code::SecurityAccessDenied),
            (0x34, Code::AuthenticationRequired),
            (0x35, Code::InvalidKey),
            (0x36, Code::ExceededNumberOfAttempts),
            (0x37, Code::RequiredTimeDelayNotExpired),
            (0x38, Code::SecureDataTransmissionRequired),
            (0x39, Code::SecureDataTransmissionNotAllowed),
            (0x3A, Code::SecureDataVerificationFailed),
            (0x50, Code::CertificateInvalidTimePeriod),
            (0x51, Code::CertificateInvalidSignature),
            (0x52, Code::CertificateInvalidChainOfTrust),
            (0x53, Code::CertificateInvalidType),
            (0x54, Code::CertificateInvalidFormat),
            (0x55, Code::CertificateInvalidContent),
            (0x56, Code::CertificateInvalidScope),
            (0x57, Code::CertificateInvalidCertificate),
            (0x58, Code::OwnershipVerificationFailed),
            (0x59, Code::ChallengeCalculationFailed),
            (0x5A, Code::SettingAccessRightsFailed),
            (0x5B, Code::SessionKeyCreationOrDerivationFailed),
            (0x5C, Code::ConfigurationDataUsageFailed),
            (0x5D, Code::DeAuthenticationFailed),
            (0x70, Code::UploadDownloadNotAccepted),
            (0x71, Code::TransferDataSuspended),
            (0x72, Code::GeneralProgrammingFailure),
            (0x73, Code::WrongBlockSequenceCounter),
            (0x78, Code::ResponsePending),
            (0x7E, Code::SubFunctionNotSupportedInActiveSession),
            (0x7F, Code::ServiceNotSupportedInActiveSession),
            (0x81, Code::RpmTooHigh),
            (0x82, Code::RpmTooLow),
            (0x83, Code::EngineIsRunning),
            (0x84, Code::EngineIsNotRunning),
            (0x85, Code::EngineRunTimeTooLow),
            (0x86, Code::TemperatureTooHigh),
            (0x87, Code::TemperatureTooLow),
            (0x88, Code::VehicleSpeedTooHigh),
            (0x89, Code::VehicleSpeedTooLow),
            (0x8A, Code::ThrottleOrPedalTooHigh),
            (0x8B, Code::ThrottleOrPedalTooLow),
            (0x8C, Code::TransmissionRangeNotInNeutral),
            (0x8D, Code::TransmissionRangeNotInGear),
            (0x8F, Code::BrakeSwitchNotClosed),
            (0x90, Code::ShifterLeverNotInPark),
            (0x91, Code::TorqueConverterClutchLocked),
            (0x92, Code::VoltageTooHigh),
            (0x93, Code::VoltageTooLow),
            (0x94, Code::ResourceTemporarilyNotAvailable),
        ];
        for (byte, code) in table {
            assert_eq!(Code::from_byte(byte), code, "0x{byte:02X}");
            assert_eq!(code.byte(), byte, "{code:?}");
        }
        assert_eq!(DEFINED.len(), table.len());
    }

    #[test]
    fn a_kwp2000_code_keeps_its_name_only_where_both_standards_agree() {
        let shared = [0x10u8, 0x11, 0x12, 0x21, 0x31, 0x33, 0x35, 0x36, 0x37, 0x78];
        for byte in 0u8..=0xFF {
            let code = NegativeResponseCode::from_byte(byte).as_kwp2000();
            assert_eq!(code.byte(), byte);
            assert_eq!(
                matches!(code, NegativeResponseCode::Other(_)),
                !shared.contains(&byte),
                "0x{byte:02X}"
            );
        }
    }

    #[test]
    fn unknown_codes_keep_their_byte() {
        for byte in [
            0x00u8, 0x01, 0x0F, 0x23, 0x32, 0x3B, 0x4F, 0x5E, 0x8E, 0x95, 0xF0, 0xFF,
        ] {
            let code = NegativeResponseCode::from_byte(byte);
            assert_eq!(code, NegativeResponseCode::Other(byte));
            assert!(code.to_string().contains(&format!("0x{byte:02X}")));
        }
    }

    #[test]
    fn display_gives_the_meaning_and_the_byte() {
        assert_eq!(
            NegativeResponseCode::RequestOutOfRange.to_string(),
            "request out of range (0x31)"
        );
    }
}
