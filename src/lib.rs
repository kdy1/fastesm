#![deny(clippy::all)]

#[macro_use]
extern crate napi_derive;

#[napi]
pub fn exec(args: Vec<String>) {
  fastesm_core::exec(args).unwrap();
}
