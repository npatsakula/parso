use super::*;

#[kani::proof]
#[kani::unwind(4)]
fn verify_merged_cert_rejects_bad_dimensions_without_panic() {
    let m_len: usize = kani::any();
    let c_len: usize = kani::any();
    kani::assume(m_len <= 2 && c_len <= 2);

    let m_trans = [0u32; 2];
    let m_accept = [None; 2];
    let cert = [0u32; 2];
    let c_trans: [&[u32]; 1] = [&m_trans[..m_len]];
    let c_accept: [&[bool]; 1] = [&[false, true][..c_len]];
    let c_start = [0u32; 1];

    let res = verify_merged_cert(
        &c_trans,
        &c_accept,
        &c_start,
        &m_trans[..m_len],
        &m_accept[..m_len],
        kani::any(),
        &cert[..c_len],
    );
    // With m_trans.len() <= 2, no valid m_states >= 1 (which requires 256*m_states >= 256) can pass.
    assert!(res.is_err());
}
