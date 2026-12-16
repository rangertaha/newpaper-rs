//! A small feed-forward network trained with backpropagation: one hidden
//! layer of ReLU units, a sigmoid output, binary cross-entropy loss and the
//! Adam optimiser. Plain Rust, no dependencies, so the weights can ship
//! inside the crate and be retrained anywhere.

use serde::{Deserialize, Serialize};

/// Network weights plus the input scaling learned from the training data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mlp {
    pub inputs: usize,
    pub hidden: usize,
    /// `hidden x inputs`, row major.
    pub w1: Vec<f64>,
    pub b1: Vec<f64>,
    pub w2: Vec<f64>,
    pub b2: f64,
    /// Per input mean and standard deviation used to standardise inputs.
    pub mean: Vec<f64>,
    pub std: Vec<f64>,
}

/// Training settings.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TrainOptions {
    pub hidden: usize,
    pub epochs: usize,
    pub learning_rate: f64,
    pub batch_size: usize,
    /// L2 penalty on the weights.
    pub weight_decay: f64,
    /// Weight of positive examples relative to negative ones; `None`
    /// balances the classes.
    pub positive_weight: Option<f64>,
    pub seed: u64,
}

impl Default for TrainOptions {
    fn default() -> Self {
        TrainOptions {
            hidden: 24,
            epochs: 40,
            learning_rate: 0.003,
            batch_size: 64,
            weight_decay: 1e-4,
            positive_weight: None,
            seed: 42,
        }
    }
}

/// A small deterministic random number generator (xorshift), so training
/// is reproducible without a dependency.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// Uniform in [0, 1).
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = (self.next_u64() % (i as u64 + 1)) as usize;
            v.swap(i, j);
        }
    }
}

fn sigmoid(z: f64) -> f64 {
    if z >= 0.0 {
        1.0 / (1.0 + (-z).exp())
    } else {
        let e = z.exp();
        e / (1.0 + e)
    }
}

#[derive(Debug, Clone)]
struct Adam {
    m: Vec<f64>,
    v: Vec<f64>,
    t: i32,
}

impl Adam {
    fn new(n: usize) -> Self {
        Adam {
            m: vec![0.0; n],
            v: vec![0.0; n],
            t: 0,
        }
    }

    fn step(&mut self, params: &mut [f64], grads: &[f64], lr: f64) {
        const B1: f64 = 0.9;
        const B2: f64 = 0.999;
        const EPS: f64 = 1e-8;
        self.t += 1;
        let c1 = 1.0 - B1.powi(self.t);
        let c2 = 1.0 - B2.powi(self.t);
        for i in 0..params.len() {
            self.m[i] = B1 * self.m[i] + (1.0 - B1) * grads[i];
            self.v[i] = B2 * self.v[i] + (1.0 - B2) * grads[i] * grads[i];
            params[i] -= lr * (self.m[i] / c1) / ((self.v[i] / c2).sqrt() + EPS);
        }
    }
}

impl Mlp {
    /// A network with small random weights.
    pub fn new(inputs: usize, hidden: usize, seed: u64) -> Self {
        let mut rng = Rng::new(seed);
        let scale = (2.0 / inputs as f64).sqrt();
        let w1 = (0..inputs * hidden)
            .map(|_| (rng.next_f64() * 2.0 - 1.0) * scale)
            .collect();
        let w2 = (0..hidden)
            .map(|_| (rng.next_f64() * 2.0 - 1.0) * (1.0 / hidden as f64).sqrt())
            .collect();
        Mlp {
            inputs,
            hidden,
            w1,
            b1: vec![0.0; hidden],
            w2,
            b2: 0.0,
            mean: vec![0.0; inputs],
            std: vec![1.0; inputs],
        }
    }

    fn standardise(&self, x: &[f64]) -> Vec<f64> {
        x.iter()
            .zip(self.mean.iter().zip(&self.std))
            .map(|(v, (m, s))| (v - m) / s)
            .collect()
    }

    /// Hidden activations and output probability for standardised `x`.
    fn forward(&self, x: &[f64]) -> (Vec<f64>, f64) {
        let mut h = vec![0.0; self.hidden];
        for (j, hj) in h.iter_mut().enumerate() {
            let row = &self.w1[j * self.inputs..(j + 1) * self.inputs];
            let z: f64 = row.iter().zip(x).map(|(w, v)| w * v).sum::<f64>() + self.b1[j];
            *hj = z.max(0.0);
        }
        let z: f64 = h.iter().zip(&self.w2).map(|(a, w)| a * w).sum::<f64>() + self.b2;
        (h, sigmoid(z))
    }

    /// Probability that `x` is positive.
    pub fn predict(&self, x: &[f64]) -> f64 {
        if x.len() != self.inputs {
            return 0.0;
        }
        self.forward(&self.standardise(x)).1
    }

    /// Mean binary cross-entropy over a data set.
    pub fn loss(&self, xs: &[Vec<f64>], ys: &[f64]) -> f64 {
        let n = xs.len().max(1) as f64;
        xs.iter()
            .zip(ys)
            .map(|(x, y)| {
                let p = self.predict(x).clamp(1e-7, 1.0 - 1e-7);
                -(y * p.ln() + (1.0 - y) * (1.0 - p).ln())
            })
            .sum::<f64>()
            / n
    }

    /// Trains a new network on `xs` (inputs) and `ys` (labels 0 to 1) with
    /// mini-batch backpropagation and Adam.
    pub fn train(xs: &[Vec<f64>], ys: &[f64], opts: &TrainOptions) -> Mlp {
        Self::train_weighted(xs, ys, None, opts)
    }

    /// Like [`Mlp::train`] with a weight per example (how much its error
    /// counts).
    pub fn train_weighted(
        xs: &[Vec<f64>],
        ys: &[f64],
        weights: Option<&[f64]>,
        opts: &TrainOptions,
    ) -> Mlp {
        let inputs = xs.first().map_or(0, Vec::len);
        let mut net = Mlp::new(inputs, opts.hidden, opts.seed);
        if xs.is_empty() {
            return net;
        }
        // Input standardisation.
        let n = xs.len() as f64;
        for i in 0..inputs {
            let m = xs.iter().map(|x| x[i]).sum::<f64>() / n;
            let v = xs.iter().map(|x| (x[i] - m).powi(2)).sum::<f64>() / n;
            net.mean[i] = m;
            net.std[i] = if v.sqrt() > 1e-9 { v.sqrt() } else { 1.0 };
        }
        let std_xs: Vec<Vec<f64>> = xs.iter().map(|x| net.standardise(x)).collect();
        net.descend(&std_xs, ys, weights, opts);
        net
    }

    /// Goes on training from this network's weights (and its input
    /// standardisation) on new examples: for small additions to what it
    /// knows, with few epochs and a low learning rate.
    pub fn fine_tune(
        &self,
        xs: &[Vec<f64>],
        ys: &[f64],
        weights: Option<&[f64]>,
        opts: &TrainOptions,
    ) -> Mlp {
        let mut net = self.clone();
        if xs.is_empty() {
            return net;
        }
        let std_xs: Vec<Vec<f64>> = xs.iter().map(|x| net.standardise(x)).collect();
        net.descend(&std_xs, ys, weights, opts);
        net
    }

    /// Mini-batch gradient descent (Adam) on standardised inputs.
    fn descend(
        &mut self,
        std_xs: &[Vec<f64>],
        ys: &[f64],
        weights: Option<&[f64]>,
        opts: &TrainOptions,
    ) {
        let inputs = self.mean.len();
        let w = |k: usize| weights.map_or(1.0, |w| w[k]);
        let pos = (0..ys.len())
            .filter(|&k| ys[k] >= 0.5)
            .map(w)
            .sum::<f64>()
            .max(1e-9);
        let neg = (0..ys.len())
            .filter(|&k| ys[k] < 0.5)
            .map(w)
            .sum::<f64>()
            .max(1e-9);
        let mean_w = (pos + neg) / ys.len() as f64;
        let pw = opts.positive_weight.unwrap_or(neg / pos).clamp(0.1, 10.0);

        let mut adam1w = Adam::new(self.w1.len());
        let mut adam1b = Adam::new(self.b1.len());
        let mut adam2w = Adam::new(self.w2.len());
        let mut adam2b = Adam::new(1);
        let mut rng = Rng::new(opts.seed ^ 0xA5A5);
        let mut order: Vec<usize> = (0..std_xs.len()).collect();
        for _epoch in 0..opts.epochs {
            rng.shuffle(&mut order);
            for batch in order.chunks(opts.batch_size.max(1)) {
                let mut g1w = vec![0.0; self.w1.len()];
                let mut g1b = vec![0.0; self.b1.len()];
                let mut g2w = vec![0.0; self.w2.len()];
                let mut g2b = 0.0;
                let bn = batch.len() as f64;
                for &k in batch {
                    let x = &std_xs[k];
                    let y = ys[k];
                    let (h, p) = self.forward(x);
                    let weight = if y >= 0.5 { pw } else { 1.0 } * weights.map_or(1.0, |w| w[k]);
                    // d(loss)/dz for sigmoid + cross-entropy.
                    let dz = (p - y) * weight / mean_w / bn;
                    g2b += dz;
                    for j in 0..self.hidden {
                        g2w[j] += dz * h[j];
                        if h[j] > 0.0 {
                            let dh = dz * self.w2[j];
                            g1b[j] += dh;
                            let row = &mut g1w[j * inputs..(j + 1) * inputs];
                            for (g, xi) in row.iter_mut().zip(x) {
                                *g += dh * xi;
                            }
                        }
                    }
                }
                for (g, w) in g1w.iter_mut().zip(&self.w1) {
                    *g += opts.weight_decay * w;
                }
                for (g, w) in g2w.iter_mut().zip(&self.w2) {
                    *g += opts.weight_decay * w;
                }
                adam1w.step(&mut self.w1, &g1w, opts.learning_rate);
                adam1b.step(&mut self.b1, &g1b, opts.learning_rate);
                adam2w.step(&mut self.w2, &g2w, opts.learning_rate);
                let mut b2 = [self.b2];
                adam2b.step(&mut b2, &[g2b], opts.learning_rate);
                self.b2 = b2[0];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fine_tuning_moves_towards_new_examples() {
        let xs: Vec<Vec<f64>> = (0..200).map(|i| vec![(i % 10) as f64]).collect();
        let ys: Vec<f64> = xs.iter().map(|x| f64::from(x[0] >= 5.0)).collect();
        let net = Mlp::train(&xs, &ys, &TrainOptions::default());
        // New examples say 3 and 4 are positive too.
        let nx: Vec<Vec<f64>> = (0..100).map(|i| vec![3.0 + (i % 2) as f64]).collect();
        let ny = vec![1.0; 100];
        let tuned = net.fine_tune(
            &nx,
            &ny,
            None,
            &TrainOptions {
                epochs: 20,
                ..TrainOptions::default()
            },
        );
        assert!(tuned.predict(&[3.0]) > net.predict(&[3.0]));
        assert_eq!(tuned.mean, net.mean);
    }

    #[test]
    fn learns_xor() {
        let xs = vec![
            vec![0.0, 0.0],
            vec![0.0, 1.0],
            vec![1.0, 0.0],
            vec![1.0, 1.0],
        ];
        let ys = vec![0.0, 1.0, 1.0, 0.0];
        let mut x2 = Vec::new();
        let mut y2 = Vec::new();
        for _ in 0..100 {
            x2.extend(xs.clone());
            y2.extend(ys.clone());
        }
        let opts = TrainOptions {
            hidden: 8,
            epochs: 60,
            learning_rate: 0.02,
            batch_size: 16,
            weight_decay: 0.0,
            ..Default::default()
        };
        let net = Mlp::train(&x2, &y2, &opts);
        for (x, y) in xs.iter().zip(&ys) {
            let p = net.predict(x);
            assert!((p - y).abs() < 0.3, "{x:?} -> {p}");
        }
        assert!(net.loss(&xs, &ys) < 0.3);
        assert_eq!(net.predict(&[1.0]), 0.0);
    }

    #[test]
    fn rng_is_deterministic() {
        let mut a = Rng::new(1);
        let mut b = Rng::new(1);
        assert_eq!(a.next_u64(), b.next_u64());
        let mut v: Vec<u32> = (0..10).collect();
        a.shuffle(&mut v);
        let mut s = v.clone();
        s.sort();
        assert_eq!(s, (0..10).collect::<Vec<_>>());
        assert!((0.0..1.0).contains(&a.next_f64()));
    }

    #[test]
    fn empty_training() {
        let n = Mlp::train(&[], &[], &TrainOptions::default());
        assert_eq!(n.inputs, 0);
    }
}
