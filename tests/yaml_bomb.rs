//! Pages that look like an API description and are made to do harm.
use fuzztally::insight::api_endpoints;

/// One page must not take the program down.
#[test]
fn deep_nesting() {
    let body = format!("openapi: 3.0.0\npaths:\n  {}x\n", "- ".repeat(100_000));
    // as large as the stack of the threads that read replies
    std::thread::Builder::new().stack_size(2 << 20).spawn(move || api_endpoints(&body)).unwrap().join().unwrap();
}

#[test]
fn aliases_inside_brackets() {
    let mut body = String::from("openapi: 3.0.0\npaths: {}\nx0: &x0 [a,a,a,a,a,a,a,a,a,a]\n");
    for i in 1..6 {
        body.push_str(&format!("x{i}: &x{i} [{}]\n", vec![format!("*x{}", i - 1); 10].join(",")));
    }
    let t = std::time::Instant::now();
    api_endpoints(&body);
    let took = t.elapsed();
    assert!(took.as_millis() < 100, "{} bytes took {took:?}", body.len());
}
