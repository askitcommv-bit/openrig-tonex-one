//! OSes without a USB backend yet: every call says so.

use crate::{ControlData, DeviceInfo, Interface, Result, TransferData, UsbError};

pub enum Connection {}

impl Connection {
    pub fn interfaces(&self) -> Result<Vec<Interface>> {
        match *self {}
    }
    pub fn raw_descriptors(&self) -> Result<Vec<u8>> {
        match *self {}
    }
    pub fn claim(&mut self, _: u8, _: bool) -> Result<()> {
        match *self {}
    }
    pub fn release(&mut self, _: u8) {
        match *self {}
    }
    pub fn control(&mut self, _: u8, _: u8, _: u16, _: u16, _: ControlData, _: u32) -> Result<usize> {
        match *self {}
    }
    pub fn transfer(&mut self, _: u8, _: TransferData, _: u32) -> Result<usize> {
        match *self {}
    }
    pub fn close(&mut self) {
        match *self {}
    }
}

pub fn devices() -> Result<Vec<DeviceInfo>> {
    Err(UsbError::Unsupported)
}

pub fn has_permission(_: &str) -> bool {
    false
}

pub fn request_permission(_: &str) -> Result<()> {
    Err(UsbError::Unsupported)
}

pub fn open(_: &str) -> Result<Connection> {
    Err(UsbError::Unsupported)
}
