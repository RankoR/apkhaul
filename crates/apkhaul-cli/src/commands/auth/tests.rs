use super::AasToken;
use crate::output::{Text, json};

#[test]
fn the_token_is_the_whole_result() {
    let token = AasToken {
        aas_token: "aas_et/secret".parse().unwrap(),
    };

    assert_eq!(token.lines(), ["aas_et/secret"]);
    assert_eq!(json(&token).unwrap(), "{\"aas_token\":\"aas_et/secret\"}\n");
}
