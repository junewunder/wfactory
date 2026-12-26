cmake_minimum_required(VERSION 3.25)
project(durations LANGUAGES CXX)

enable_testing()
add_executable(minutes_test minutes_test.cpp)
add_test(NAME half_hour COMMAND minutes_test)
