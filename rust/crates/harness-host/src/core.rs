//! Compute core (Rust, in-process).
//!
//! Triển khai cosine top-k + softmax, dùng trực tiếp trong binary.

pub const ABI_VERSION: i32 = 1;

pub trait ComputeCore {
    fn abi_version(&self) -> i32;
}

pub struct NoopCore;

impl ComputeCore for NoopCore {
    fn abi_version(&self) -> i32 {
        ABI_VERSION
    }
}

#[derive(Debug, Clone, Default)]
pub struct NativeCore;

impl NativeCore {
    pub fn new() -> Self {
        Self
    }

    pub fn version(&self) -> i32 {
        ABI_VERSION
    }

    /// Cosine top-k; trả `(indices, scores)` xếp giảm dần cho từng query.
    pub fn cosine_topk(
        &self,
        query: &[f32],
        nq: usize,
        corpus: &[f32],
        n: usize,
        dim: usize,
        k: usize,
    ) -> Result<(Vec<u32>, Vec<f32>), String> {
        if nq == 0 || n == 0 || dim == 0 || k == 0 {
            return Err("nq/n/dim/k phải > 0".to_string());
        }
        if query.len() < nq * dim {
            return Err(format!("query có {} f32, cần {}", query.len(), nq * dim));
        }
        if corpus.len() < n * dim {
            return Err(format!("corpus có {} f32, cần {}", corpus.len(), n * dim));
        }
        let effective_k = k.min(n);
        let mut indices = vec![0u32; nq * k];
        let mut scores = vec![f32::NEG_INFINITY; nq * k];

        for qi in 0..nq {
            let q = &query[qi * dim..(qi + 1) * dim];
            let mut q_norm = 0.0f64;
            for &v in q {
                let v = v as f64;
                q_norm += v * v;
            }
            let q_norm = q_norm.sqrt();
            if q_norm == 0.0 {
                return Err("query có norm 0".to_string());
            }
            let out_base = qi * k;
            for ci in 0..n {
                let c = &corpus[ci * dim..(ci + 1) * dim];
                let mut dot = 0.0f64;
                let mut c_norm = 0.0f64;
                for d in 0..dim {
                    let qv = q[d] as f64;
                    let cv = c[d] as f64;
                    dot += qv * cv;
                    c_norm += cv * cv;
                }
                let c_norm = c_norm.sqrt();
                if c_norm == 0.0 {
                    continue;
                }
                let score = (dot / (q_norm * c_norm)) as f32;

                // chèn vào top-k giảm dần
                let mut pos = effective_k;
                while pos > 0 {
                    let prev = pos - 1;
                    let cur = scores[out_base + prev];
                    if score <= cur {
                        break;
                    }
                    if pos < effective_k {
                        scores[out_base + pos] = cur;
                        indices[out_base + pos] = indices[out_base + prev];
                    }
                    scores[out_base + prev] = score;
                    indices[out_base + prev] = ci as u32;
                    pos = prev;
                }
            }
            // các slot ngoài effective_k giữ mặc định (0, -inf) nhưng k có thể > n đã clamp
            // nếu k > n thì phần còn lại không có ý nghĩa; giữ giá trị sentinel rõ ràng
            for slot in effective_k..k {
                indices[out_base + slot] = 0;
                scores[out_base + slot] = f32::NEG_INFINITY;
            }
        }
        Ok((indices, scores))
    }

    pub fn softmax(&self, logits: &[f32]) -> Result<Vec<f32>, String> {
        if logits.is_empty() {
            return Err("logits rỗng".to_string());
        }
        let mut max_value = f64::NEG_INFINITY;
        for &v in logits {
            max_value = max_value.max(v as f64);
        }
        let mut out = vec![0f32; logits.len()];
        let mut total = 0.0f64;
        for (i, &v) in logits.iter().enumerate() {
            let e = ((v as f64) - max_value).exp();
            out[i] = e as f32;
            total += e;
        }
        if total == 0.0 {
            return Err("tổng softmax bằng 0".to_string());
        }
        let inv = 1.0f64 / total;
        for v in &mut out {
            *v = ((*v as f64) * inv) as f32;
        }
        Ok(out)
    }

    /// Tự kiểm tra correctness, dùng cho `harness core`.
    pub fn self_test(&self) -> Result<Vec<String>, String> {
        let mut lines = Vec::new();
        let version = self.version();
        lines.push(format!("abi_version = {version}"));
        if version != ABI_VERSION {
            return Err(format!("phiên bản core lệch: {version}, cần {ABI_VERSION}"));
        }

        // 3 vector 2 chiều; query [1,0] khớp v0 tuyệt đối rồi tới v2.
        let corpus = [1.0f32, 0.0, 0.0, 1.0, 0.9, 0.1];
        let query = [1.0f32, 0.0];
        let (indices, scores) = self.cosine_topk(&query, 1, &corpus, 3, 2, 2)?;
        if indices[0] != 0 || indices[1] != 2 {
            return Err(format!(
                "cosine top-k sai: indices={indices:?}, mong đợi [0, 2]"
            ));
        }
        if (scores[0] - 1.0).abs() > 1e-4 || (scores[1] - 0.993_883_8).abs() > 1e-3 {
            return Err(format!("cosine score sai: {scores:?}"));
        }
        lines.push(format!(
            "cosine_topk = OK (idx {:?}, score {:.5}, {:.5})",
            &indices[..2],
            scores[0],
            scores[1]
        ));

        let out = self.softmax(&[1.0, 2.0, 3.0])?;
        let sum: f32 = out.iter().sum();
        if (sum - 1.0).abs() > 1e-5 {
            return Err(format!("softmax tổng {sum}, mong đợi 1"));
        }
        if !(out[0] < out[1] && out[1] < out[2]) {
            return Err(format!("softmax không tăng dần: {out:?}"));
        }
        lines.push(format!("softmax = OK (sum {sum:.6}, max {:.6})", out[2]));
        Ok(lines)
    }
}

impl ComputeCore for NativeCore {
    fn abi_version(&self) -> i32 {
        self.version()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noop_core_matches_abi() {
        assert_eq!(NoopCore.abi_version(), ABI_VERSION);
    }

    #[test]
    fn self_test_passes() {
        let core = NativeCore::new();
        let lines = core.self_test().unwrap();
        assert!(lines.iter().any(|line| line.contains("cosine_topk = OK")));
        assert!(lines.iter().any(|line| line.contains("softmax = OK")));
    }
}
