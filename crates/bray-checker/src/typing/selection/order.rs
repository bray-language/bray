pub(super) fn sort_by_key<T, K, F>(values: &mut [T], key: F)
where
    K: Ord,
    F: for<'item> Fn(&'item T) -> &'item K + Copy,
{
    values.sort_unstable_by(|left, right| key(left).cmp(key(right)));
}
